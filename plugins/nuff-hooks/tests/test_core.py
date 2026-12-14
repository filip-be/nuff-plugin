"""Tests for nuff_hooks_core. Run: py -3 -m unittest discover -s plugins/nuff-hooks/tests -v"""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "core"))

import nuff_hooks_core as core  # noqa: E402

HOME = "C:\\Users\\me"
TEMP = "C:\\Users\\me\\AppData\\Local\\Temp"
WORKSPACE = "D:\\work\\proj"


def ctx(workspace=WORKSPACE, cwd=None, env=None):
    base = {"USERPROFILE": HOME, "TEMP": TEMP, "TMP": TEMP, "PROJ": WORKSPACE}
    return core.Context(workspace=workspace, cwd=cwd or workspace, session_id="sess-1", env=env or base)


def patch(test, *patchers):
    for patcher in patchers:
        patcher.start()
        test.addCleanup(patcher.stop)


def configure(test, config):
    """Serve `config` (None: no file) as ~/.nuff-hooks.json."""
    def read(_path):
        if config is None:
            raise FileNotFoundError(_path)
        return config
    patch(test, mock.patch.object(core, "_read_config", side_effect=read))


class WindowsCase(unittest.TestCase):
    """Windows rules, checked on any OS."""

    def setUp(self):
        patch(self, mock.patch.object(core, "WINDOWS", True),
              mock.patch.object(core.tempfile, "gettempdir", return_value=TEMP))
        configure(self, None)


class PosixCase(unittest.TestCase):
    """Linux and macOS rules, checked on any OS."""

    def setUp(self):
        patch(self, mock.patch.object(core, "WINDOWS", False),
              mock.patch.object(core.tempfile, "gettempdir", return_value=POSIX_TMPDIR))
        configure(self, None)


class FileTools(WindowsCase):
    def test_reads(self):
        cases = {
            "C:\\Windows\\win.ini": "deny",
            "D:\\anything\\x.txt": "allow",
            HOME + "\\.claude\\settings.json": "allow",
            HOME + "\\.claude-other\\x": "deny",
            HOME + "\\.ssh\\id_rsa": "deny",
            TEMP + "\\scratch\\x": "allow",
            "\\\\server\\share\\x": "deny",
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                self.assertEqual(core.check_read(path, ctx()).kind, expected)

    def test_writes(self):
        cases = {
            WORKSPACE + "\\src\\a.py": "allow",
            "D:\\work\\other\\a.py": "deny",
            "D:\\work\\proj-evil\\a.py": "deny",
            "D:\\.slop-trash\\x": "allow",
            HOME + "\\.copilot\\x": "allow",
            TEMP + "\\x": "allow",
            "C:\\x": "deny",
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                self.assertEqual(core.check_write(path, ctx()).kind, expected)

    def test_search(self):
        self.assertEqual(core.check_search(None, "**/*.py", ctx()).kind, "allow")
        self.assertEqual(core.check_search("C:\\x", None, ctx()).kind, "deny")
        self.assertEqual(core.check_search(None, "C:/Windows/**/*.ini", ctx()).kind, "deny")
        self.assertEqual(core.check_search("D:\\other", "*.md", ctx()).kind, "allow")

    def test_patch(self):
        add = "*** Begin Patch\n*** Add File: D:\\work\\proj\\a.txt\n+hi\n*** End Patch\n"
        update = "*** Begin Patch\n*** Update File: C:\\x.txt\n@@\n-a\n+b\n*** End Patch\n"
        delete = "*** Begin Patch\n*** Delete File: D:\\work\\proj\\a.txt\n*** End Patch\n"
        relative = "*** Begin Patch\n*** Add File: src/new.py\n+x\n*** End Patch\n"
        self.assertEqual(core.check_patch(add, ctx()).kind, "allow")
        self.assertEqual(core.check_patch(update, ctx()).kind, "deny")
        self.assertEqual(core.check_patch(delete, ctx()).kind, "deny")
        self.assertEqual(core.check_patch(relative, ctx()).kind, "allow")

    def test_extended_length_paths(self):
        ext_ws = "\\\\?\\" + WORKSPACE
        for workspace, cwd in ((WORKSPACE, ext_ws), (ext_ws, WORKSPACE), (ext_ws, ext_ws)):
            with self.subTest(workspace=workspace, cwd=cwd):
                c = ctx(workspace=workspace, cwd=cwd)
                self.assertEqual(core.check_read("apps/nuff-pulse", c).kind, "allow")
                self.assertEqual(core.check_write("web\\activity.ts", c).kind, "allow")
                self.assertEqual(core.check_write(WORKSPACE + "\\web\\activity.ts", c).kind, "allow")
                self.assertEqual(core.check_write(ext_ws + "\\web\\activity.ts", c).kind, "allow")
                self.assertEqual(core.check_write("..\\other\\a.ts", c).kind, "deny")
                self.assertEqual(core.check_read("\\\\?\\C:\\Windows\\win.ini", c).kind, "deny")
                self.assertEqual(core.check_read("\\\\?\\UNC\\server\\share\\x", c).kind, "deny")
                self.assertEqual(core.check_read("\\\\.\\PhysicalDrive0", c).kind, "deny")
        unc = ctx(workspace="\\\\server\\share\\proj", cwd="\\\\server\\share\\proj")
        self.assertEqual(core.check_read("a.txt", unc).kind, "deny")
        self.assertEqual(core.check_write("a.txt", unc).kind, "deny")


class Shell(WindowsCase):
    def assertShell(self, cases, shell):
        for command, expected in cases:
            with self.subTest(command=command):
                decision = core.check_shell(command, shell, ctx())
                self.assertEqual(decision.kind, expected, decision.reason)

    def test_bash(self):
        self.assertShell([
            ("ls -la", "allow"),
            ("cat /c/Windows/win.ini", "deny"),
            ("cat /mnt/c/Windows/win.ini", "deny"),
            ("cat //server/share/x", "deny"),
            ("cat /d/other/x", "allow"),
            ("cat /etc/passwd", "deny"),
            ("cat /tmp/x", "allow"),
            ("cat ~/.claude/x", "allow"),
            ("cat $HOME/.ssh/id_rsa", "deny"),
            ('cat "$UNKNOWN/x"', "deny"),
            ('cat "$PROJ/README.md"', "allow"),
            ("cat $(echo C:/x)", "deny"),
            ("echo hi > /c/x", "deny"),
            ("echo hi > out.txt 2>&1", "allow"),
            ("ls 2>/dev/null", "allow"),
            ("git status", "allow"),
            ("git -C D:/other log", "deny"),
            ("python D:/tools/x.py", "deny"),
            ("python scripts/x.py --out=build/x", "allow"),
            ("npm install --prefix=C:/x", "deny"),
            ("cd /c/Users && ls", "deny"),
            ("cd D:/other && touch x", "deny"),
            ("cd D:/other && cat x", "allow"),
            ("cp D:/other/a ./b", "allow"),
            ("cp a C:/x", "deny"),
            ("mv D:/other/a ./b", "deny"),
            ("sed -i s/a/b/ D:/other/f", "deny"),
            ("sed s/a/b/ D:/other/f", "allow"),
            ("grep -rn foo C:/x", "deny"),
            ("grep -c foo D:/x", "allow"),
            ("head -n 5 C:/x", "deny"),
            ("git commit -m \"$(cat <<'EOF'\nfix C:/x handling\nEOF\n)\"", "allow"),
            ('cmd //c "type C:\\x"', "deny"),
            ('cmd //c "type D:\\x"', "allow"),
            ('bash -c "cat C:/x"', "deny"),
            ("bash -c \"bash -c 'ls'\"", "deny"),
            ('bash -c "ls $(pwd)"', "deny"),
            ('eval "ls"', "deny"),
            ("echo cm0gLXJmIC8= | base64 -d | sh", "deny"),
            ("echo x | sh", "allow"),
            ('git -C "D:/other repo" reset --hard', "deny"),
            ('git commit -m "C: drive notes, see docs"', "allow"),
            ("grep -f C:/private/patterns.txt D:/data.txt", "deny"),
            ("rg --file=C:/p.txt foo", "deny"),
            ("sed -f C:/script.sed D:/x", "deny"),
            ('echo "$(rm -rf dir)"', "deny"),
            ('echo "$(cat C:/x)"', "deny"),
            ("echo `rm x`", "deny"),
            ('echo "today is $(date)"', "allow"),
            ('git -C "/d/other repo" reset --hard', "deny"),
            ('git -C "../other repo" status', "deny"),
            ("cd D:/other && echo `touch x`", "deny"),
            ('cd D:/other && echo "$(touch x)"', "deny"),
            ("echo `date`", "allow"),
            ('for d in /d/a /d/b; do echo "== $d"; (cd $d; git log -2; grep -ril x . | head -20); done', "allow"),
            ("for d in /d/a /c/x; do cat $d/f; done", "deny"),
            ("for d in /d/a /d/b; do touch $d/f; done", "deny"),
            ("for d in src lib; do touch $d/f; done", "allow"),
            ("for d in /d/a /d/b; do cd $d; touch f; done", "deny"),
            ("for d in src /d/b; do cd $d; touch f; done", "deny"),
            ("for f in *.py; do wc -l $f > $f.count; done", "allow"),
            ("for d in src; do d=/c/x; touch $d; done", "deny"),
            ("for d in src; do read d; touch $d; done", "deny"),
            ("touch $d; for d in src; do :; done", "deny"),
            ("for d; do touch $d; done", "deny"),
            ("if test -f x; then cat C:/x; fi", "deny"),
            ("if test -f x; then cat x; else cat D:/y; fi", "allow"),
            ("while true; do touch C:/x; done", "deny"),
            ("for d in $(ls C:/); do echo $d; done", "deny"),
        ], "bash")

    def test_powershell(self):
        self.assertShell([
            ("Get-Content C:\\Windows\\win.ini", "deny"),
            ("gc $env:USERPROFILE\\.claude\\x", "allow"),
            ("gc ${env:USERPROFILE}\\.ssh\\x", "deny"),
            ("Get-Content $env:NOPE\\x", "deny"),
            ("Get-ChildItem | Where-Object { $_.Length -gt 1 } | Select-Object Name", "allow"),
            ("Get-ChildItem C:\\ | Out-File $env:TEMP\\x.txt", "deny"),
            ("'hi' | Out-File D:\\work\\proj\\x.txt", "allow"),
            ("Set-Content -Path C:\\x -Value hi", "deny"),
            ("Set-Content -Path x.txt -Value 'C:\\y'", "allow"),
            ("New-Item -ItemType Directory -Path D:\\work\\proj\\new -Force | Out-Null", "allow"),
            ("git status 2>&1 | Select-Object -First 5", "allow"),
            ("iex 'ls'", "deny"),
            ("Invoke-Expression $cmd", "deny"),
            ("& $cmd", "deny"),
            ("& 'C:\\Program Files\\Git\\bin\\git.exe' status", "allow"),
            ("pwsh -EncodedCommand abc", "deny"),
            ("powershell -enc abc", "deny"),
            ('powershell -NoProfile -Command "Get-Content C:\\x"', "deny"),
            ('pwsh -NoProfile -Command "Get-Content D:\\x"', "allow"),
            ('pwsh -c "Remove-Item x"', "deny"),
            ("[System.IO.File]::ReadAllText('C:\\x')", "deny"),
            ("[IO.File]::WriteAllText('D:\\work\\proj\\a.txt', 'x')", "allow"),
            ("[IO.File]::Delete('a.txt')", "deny"),
            ("[IO.File]::ReadAllText($p)", "deny"),
            ("[IO.Path]::GetFileName($p)", "allow"),
            ("$b = [System.Convert]::FromBase64String('abc')", "deny"),
            ("Get-ChildItem | ForEach-Object { Remove-Item $_ }", "deny"),
            ("Copy-Item D:\\other\\a -Destination C:\\x", "deny"),
            ("Copy-Item D:\\other\\a -Destination .\\b", "allow"),
            ("Move-Item a b", "allow"),
            ('cmd /c "del x"', "deny"),
            ("cmd /c type C:\\x", "deny"),
            ("Remove-Item C:\\x", "deny"),
            ("Remove-Item D:\\.slop-trash\\x", "deny"),
            ("Remove-Item -Filter *.log .", "deny"),
            ("Remove-Item D:\\work\\proj -Recurse", "deny"),
            ("Remove-Item x; Get-ChildItem", "deny"),
            ("Get-Content 'unterminated", "deny"),
            ('pwsh -WorkingDirectory D:\\other -Command "Set-Content x.txt hi"', "deny"),
            ('pwsh -wd D:\\work\\proj\\sub -Command "Set-Content x.txt hi"', "allow"),
            ("[IO.File]::Open('D:\\other\\x.txt', 'Create')", "deny"),
            ("[IO.File]::OpenRead('D:\\other\\x.txt')", "allow"),
            ('Write-Output "$(Remove-Item x)"', "deny"),
            ('Write-Output "$(Get-Content C:\\x)"', "deny"),
        ], "powershell")


class ReadRoots(WindowsCase):
    def ctx(self, config=None, workspace=WORKSPACE, cwd=None):
        if config is not None:
            configure(self, config)
        env = {"USERPROFILE": HOME, "TEMP": TEMP, "TMP": TEMP}
        return core.Context(workspace=workspace, cwd=cwd or workspace, session_id="s", env=env)

    def test_no_config(self):
        decision = core.check_read("C:\\DEV\\proj\\a.py", self.ctx())
        self.assertEqual(decision.kind, "deny")
        self.assertIn(HOME + "\\.nuff-hooks.json", decision.reason)

    def test_configured_roots(self):
        context = lambda: self.ctx('{"readRoots": ["C:\\\\DEV", "E:/src/", "~\\\\code"]}')
        self.assertEqual(core.read_roots(context()), ["C:\\DEV", "E:\\src", HOME + "\\code"])
        cases = {
            "C:\\DEV\\proj\\a.py": "allow",
            "C:\\DEV": "allow",
            "c:\\dev\\x": "allow",
            "C:\\DEVX\\a.py": "deny",
            "C:\\DEV\\..\\Windows\\win.ini": "deny",
            "E:\\src\\a": "allow",
            "C:\\Windows\\win.ini": "deny",
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                self.assertEqual(core.check_read(path, context()).kind, expected)
        self.assertEqual(core.check_write("C:\\DEV\\x", context()).kind, "deny")
        self.assertEqual(core.check_shell("cat /c/DEV/x && cd C:/DEV/r && grep -rn foo .", "bash", context()).kind, "allow")
        self.assertEqual(core.check_shell("Get-Content C:\\DEV\\x", "powershell", context()).kind, "allow")
        denied = core.check_shell("cat C:/Windows/win.ini", "bash", context())
        self.assertIn("C:\\DEV, E:\\src", denied.reason)

    def test_invalid_config_drops_all_roots(self):
        for config, message in [
            ("{not json", "could not be read"),
            ('{"readRoots": "C:\\\\DEV"}', "must be a list"),
            ('{"readRoots": ["C:\\\\DEV", "DEV"]}', "not an absolute path"),
            ('{"readRoots": ["\\\\\\\\server\\\\share"]}', "not an absolute path"),
        ]:
            with self.subTest(config=config):
                decision = core.check_read("C:\\DEV\\a.py", self.ctx(config))
                self.assertEqual(decision.kind, "deny")
                self.assertIn(message, decision.reason)

    def test_workspace_is_readable(self):
        workspace = "C:\\DEV\\proj"
        self.assertEqual(core.check_read(workspace + "\\.gitignore", self.ctx(workspace=workspace)).kind, "allow")
        self.assertEqual(core.check_shell("cat .gitignore", "bash", self.ctx(workspace=workspace)).kind, "allow")
        self.assertEqual(core.check_read("C:\\DEV\\other\\x", self.ctx(workspace=workspace)).kind, "deny")

    def test_line_counts_are_not_paths(self):
        context = lambda: self.ctx(workspace="C:\\DEV\\proj", cwd="C:\\elsewhere")
        for command in ["git show HEAD | tail -5", "head -20 /d/x", "tail +5 /d/x", "git log | head -n 5"]:
            with self.subTest(command=command):
                decision = core.check_shell(command, "bash", context())
                self.assertEqual(decision.kind, "allow", decision.reason)
        self.assertEqual(core.check_shell("tail -5 secret.txt", "bash", context()).kind, "deny")
        self.assertEqual(core.check_shell("touch -5", "bash", context()).kind, "deny")


class Rewrite(unittest.TestCase):
    def setUp(self):
        self.workspace = Path(tempfile.mkdtemp(prefix="nuff-ws-"))
        self.trash = Path(tempfile.mkdtemp(prefix="nuff-trash-"))
        patcher = mock.patch.object(core, "TRASH", str(self.trash))
        patcher.start()
        self.addCleanup(patcher.stop)
        self.addCleanup(shutil.rmtree, self.workspace, ignore_errors=True)
        self.addCleanup(shutil.rmtree, self.trash, ignore_errors=True)
        (self.workspace / "a.txt").write_text("first")
        (self.workspace / "b.log").write_text("b")
        (self.workspace / "c.log").write_text("c")
        (self.workspace / "dir").mkdir()
        (self.workspace / "dir" / "inner.txt").write_text("inner")
        self.ctx = core.Context(workspace=str(self.workspace), cwd=str(self.workspace), session_id="sess-1")

    def in_trash(self, name):
        source = self.workspace / name
        return Path(core.trash_path(str(source), self.ctx))

    def run_shell(self, command, shell):
        if shell == "bash":
            if os.name == "nt":
                bash = Path(os.environ.get("ProgramFiles", "C:\\Program Files")) / "Git" / "bin" / "bash.exe"
            else:
                bash = Path(shutil.which("bash") or "/bin/bash")
            if not bash.exists():
                self.skipTest("bash not installed")
            argv = [str(bash), "-c", command]
        else:
            pwsh = shutil.which("pwsh")
            if not pwsh:
                self.skipTest("pwsh not installed")
            argv = [pwsh, "-NoProfile", "-NonInteractive", "-Command", command]
        result = subprocess.run(argv, cwd=self.workspace, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_trash_layout(self):
        source = "D:\\nuff\\src\\a.md" if os.name == "nt" else "/nuff/src/a.md"
        dest = core.trash_path(source, self.ctx)
        self.assertEqual(dest, os.path.join(str(self.trash), self.workspace.name, "sess-1", "nuff", "src", "a.md"))

    def test_bash_rm_moves_files_and_dirs(self):
        decision = core.check_shell("rm -rf a.txt dir", "bash", self.ctx)
        self.assertEqual(decision.kind, "rewrite", decision.reason)
        self.assertIn("mv -f", decision.command)
        output = self.run_shell(decision.command, "bash")
        self.assertIn("moved 2 item(s)", output)
        self.assertFalse((self.workspace / "a.txt").exists())
        self.assertEqual(self.in_trash("a.txt").read_text(), "first")
        self.assertEqual((self.in_trash("dir") / "inner.txt").read_text(), "inner")

    def test_wildcards_expand(self):
        decision = core.check_shell("rm *.log", "bash", self.ctx)
        self.assertEqual(decision.kind, "rewrite", decision.reason)
        self.assertIn("b.log", decision.command)
        self.assertIn("c.log", decision.command)
        self.assertNotIn("a.txt", decision.command)

    def test_powershell_remove_item_moves(self):
        decision = core.check_shell("Remove-Item -Recurse -Force a.txt, dir", "powershell", self.ctx)
        self.assertEqual(decision.kind, "rewrite", decision.reason)
        self.run_shell(decision.command, "powershell")
        self.assertFalse((self.workspace / "dir").exists())
        self.assertEqual(self.in_trash("a.txt").read_text(), "first")
        self.assertTrue((self.in_trash("dir") / "inner.txt").exists())

    def test_second_removal_overwrites(self):
        self.run_shell(core.check_shell("Remove-Item a.txt", "powershell", self.ctx).command, "powershell")
        (self.workspace / "a.txt").write_text("second")
        self.run_shell(core.check_shell("Remove-Item a.txt", "powershell", self.ctx).command, "powershell")
        self.assertEqual(self.in_trash("a.txt").read_text(), "second")

    def test_replayed_rewrite_is_allowed(self):
        # Agents see the rewritten command and may send it again themselves.
        for command, shell in (("rm a.txt", "bash"), ("Remove-Item -Recurse dir", "powershell")):
            with self.subTest(shell=shell):
                rewritten = core.check_shell(command, shell, self.ctx)
                self.assertEqual(rewritten.kind, "rewrite", rewritten.reason)
                replay = core.check_shell(rewritten.command, shell, self.ctx)
                self.assertEqual(replay.kind, "allow", replay.reason)

    def test_missing_targets_become_noop(self):
        for command, shell in (("rm -f nope.txt", "bash"), ("Remove-Item nope.txt", "powershell")):
            with self.subTest(shell=shell):
                decision = core.check_shell(command, shell, self.ctx)
                self.assertEqual(decision.kind, "rewrite")
                self.assertIn("nothing to remove", decision.command)

    def test_compound_removal_is_denied_with_hint(self):
        decision = core.check_shell("rm a.txt && ls", "bash", self.ctx)
        self.assertEqual(decision.kind, "deny")
        self.assertIn("standalone", decision.reason)



POSIX_HOME = "/home/me"
POSIX_TMPDIR = "/var/folders/xy/T/"  # macOS; gettempdir() follows TMPDIR
POSIX_WORKSPACE = "/home/me/work/proj"


def posix_ctx(workspace=POSIX_WORKSPACE, cwd=None, env=None):
    base = {"HOME": POSIX_HOME, "TMPDIR": POSIX_TMPDIR, "PROJ": POSIX_WORKSPACE}
    return core.Context(workspace=workspace, cwd=cwd or workspace, session_id="sess-1", env=env or base)


class Posix(PosixCase):
    def test_file_tools(self):
        reads = {
            POSIX_WORKSPACE + "/src/a.py": "allow",
            "/etc/passwd": "deny",
            "/home/me/work/other/x": "deny",
            POSIX_HOME + "/.claude/settings.json": "allow",
            POSIX_HOME + "/.ssh/id_rsa": "deny",
            "/tmp/claude-0/scratch/x": "allow",
            "/var/folders/xy/T/x": "allow",
            "/private/var/folders/xy/T/x": "allow",
            "/private/tmp/x": "allow",
            "/var/folders/other/x": "deny",
            "//etc/passwd": "deny",
            "src/../../other/x": "deny",
            "D:\\other\\x": "allow",  # a file named so inside the Workspace
        }
        for path, expected in reads.items():
            with self.subTest(read=path):
                self.assertEqual(core.check_read(path, posix_ctx()).kind, expected)
        writes = {
            POSIX_WORKSPACE + "/a.py": "allow",
            "/home/me/work/proj-evil/a.py": "deny",
            POSIX_HOME + "/.slop-trash/x": "allow",
            POSIX_HOME + "/.bashrc": "deny",
            "/tmp/x": "allow",
            "/usr/local/bin/x": "deny",
        }
        for path, expected in writes.items():
            with self.subTest(write=path):
                self.assertEqual(core.check_write(path, posix_ctx()).kind, expected)
        self.assertEqual(core.check_search("/etc", None, posix_ctx()).kind, "deny")
        self.assertEqual(core.check_search(None, "/etc/**/*.conf", posix_ctx()).kind, "deny")
        self.assertEqual(core.check_search(None, "src/**/*.py", posix_ctx()).kind, "allow")

    def test_case_sensitive(self):
        self.assertEqual(core.check_write("/home/me/work/PROJ/a.py", posix_ctx()).kind, "deny")

    def test_bash(self):
        for command, expected in [
            ("ls -la", "allow"),
            ("cat /etc/passwd", "deny"),
            ("cat /d/other/x", "deny"),  # no drive mapping on POSIX
            ("cat ~/.claude/x", "allow"),
            ("cat $HOME/.ssh/id_rsa", "deny"),
            ('cat "$PROJ/README.md"', "allow"),
            ("echo hi > /dev/stderr", "allow"),
            ("echo hi > /dev/null 2>&1", "allow"),
            ("echo hi > nul", "allow"),  # a file in the Workspace
            ("touch /usr/local/x", "deny"),
            ("cd /etc && cat passwd", "deny"),
            ("cd /tmp && touch x", "allow"),
            ("cp /etc/hosts .", "deny"),
            ("cp a /home/me/x", "deny"),
            ("git -C /home/me/other log", "deny"),
            ("for d in src /etc; do cat $d/x; done", "deny"),
            ("rm -rf /", "deny"),
            ("rm a.txt && ls", "deny"),
        ]:
            with self.subTest(command=command):
                decision = core.check_shell(command, "bash", posix_ctx())
                self.assertEqual(decision.kind, expected, decision.reason)

    def test_powershell(self):
        for command, expected in [
            ("Get-Content /etc/passwd", "deny"),
            ("Get-Content src\\a.py", "allow"),
            ("Get-Content ..\\..\\x", "deny"),
            ("Set-Content -Path $env:HOME/.claude/x -Value hi", "allow"),
            ("'x' | Out-File $null", "allow"),
        ]:
            with self.subTest(command=command):
                decision = core.check_shell(command, "powershell", posix_ctx())
                self.assertEqual(decision.kind, expected, decision.reason)

    def test_messages_name_posix_trash(self):
        decision = core.check_write("/etc/x", posix_ctx())
        self.assertIn("/home/me/.slop-trash", decision.reason)
        self.assertNotIn("D:", decision.reason)
        decision = core.check_read("/etc/x", posix_ctx())
        self.assertIn("the Read Zone is the Workspace, the agent's home dirs", decision.reason)
        self.assertIn("/home/me/.nuff-hooks.json", decision.reason)

    def test_trash_is_under_home(self):
        self.assertEqual(core.trash_path("/home/me/work/proj/a.txt", posix_ctx()),
                         "/home/me/.slop-trash/proj/sess-1/home/me/work/proj/a.txt")

    def test_removal_inside_trash_is_denied(self):
        with mock.patch.object(core.os.path, "lexists", return_value=True):
            decision = core.check_shell("rm /home/me/.slop-trash/proj/x", "bash", posix_ctx())
        self.assertEqual(decision.kind, "deny")
        self.assertIn("only the user empties Trash", decision.reason)

    def test_quoting_keeps_backslashes(self):
        exists = lambda path: not path.startswith(POSIX_HOME + "/.slop-trash")  # the source, not a Trash copy
        with mock.patch.object(core.os.path, "lexists", side_effect=exists):
            decision = core.check_shell("rm 'a\\b.txt'", "bash", posix_ctx())
        self.assertEqual(decision.kind, "rewrite", decision.reason)
        self.assertIn("'/home/me/work/proj/a\\b.txt'", decision.command)


class PosixReadRoots(PosixCase):
    def test_configured_roots(self):
        configure(self, '{"readRoots": ["/opt/src/", "~/code", "/usr"]}')
        context = posix_ctx()
        self.assertEqual(core.read_roots(context), ["/opt/src", "/home/me/code", "/usr"])
        for path, expected in {"/opt/src/a": "allow", "/opt/srcx/a": "deny", "/home/me/code/x": "allow",
                               "/usr/include/stdio.h": "allow", "/etc/passwd": "deny"}.items():
            with self.subTest(path=path):
                self.assertEqual(core.check_read(path, posix_ctx()).kind, expected)
        self.assertEqual(core.check_write("/opt/src/a", posix_ctx()).kind, "deny")

    def test_relative_or_windows_root_drops_all(self):
        for config in ('{"readRoots": ["/opt", "src"]}', '{"readRoots": ["C:\\\\DEV"]}'):
            with self.subTest(config=config):
                configure(self, config)
                decision = core.check_read("/opt/a", posix_ctx())
                self.assertEqual(decision.kind, "deny")
                self.assertIn("not an absolute path like /opt/src", decision.reason)


class ReadAnywhere(PosixCase):
    """Adapter switches for sandboxed sessions: reads not checked, extra Write Zone roots."""

    def sandboxed(self, **fields):
        context = posix_ctx(workspace="/home/user/proj", env={"HOME": "/root", "TMPDIR": POSIX_TMPDIR})
        context.read_anywhere = True
        context.extra_write_roots = ("/mnt/user-data",)
        for name, value in fields.items():
            setattr(context, name, value)
        return context

    def test_reads_anywhere(self):
        for path in ("/etc/passwd", "/usr/include/stdio.h", "/home/user/other/x", "/root/.ccr/README.md"):
            with self.subTest(path=path):
                self.assertEqual(core.check_read(path, self.sandboxed()).kind, "allow")
        for command in ("cat /etc/hosts", "grep -r x /opt", "head $UNKNOWN/x", "cat < /etc/hosts", "ls ~"):
            with self.subTest(command=command):
                self.assertEqual(core.check_shell(command, "bash", self.sandboxed()).kind, "allow")

    def test_writes_still_guarded(self):
        cases = {
            "/home/user/proj/a.py": "allow",
            "/mnt/user-data/outputs/report.md": "allow",
            "/root/.slop-trash/x": "allow",
            "/etc/hosts": "deny",
            "/home/user/other/a.py": "deny",
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                self.assertEqual(core.check_write(path, self.sandboxed()).kind, expected)
        decision = core.check_shell("cp /etc/hosts /usr/x", "bash", self.sandboxed())
        self.assertEqual(decision.kind, "deny")
        self.assertIn("/mnt/user-data", decision.reason)

    def test_removals_and_evasion_still_checked(self):
        self.assertEqual(core.check_shell("rm -rf build", "bash", self.sandboxed()).kind, "rewrite")
        self.assertEqual(core.check_shell("eval x", "bash", self.sandboxed()).kind, "deny")

    def test_off_by_default(self):
        context = posix_ctx()
        self.assertEqual(core.check_read("/etc/passwd", context).kind, "deny")
        self.assertEqual(core.check_write("/mnt/user-data/x", context).kind, "deny")



class NoTrash(PosixCase):
    """Adapter switches for agents whose hooks can only allow or deny: no Trash, extra Read Zone roots."""

    def context(self):
        context = posix_ctx(workspace="/home/user/proj", env={"HOME": "/home/user", "TMPDIR": POSIX_TMPDIR})
        context.trash = False
        context.extra_read_roots = ("/home/user/.agent",)
        context.extra_write_roots = ("/home/user/.agent/sessions/s1",)
        return context

    def test_removals_are_checked_as_writes(self):
        cases = {
            "rm -rf build": "allow",
            "rm -f a.txt && echo done": "allow",
            "cd sub && rm x": "allow",
            "find . -name '*.pyc' -delete": "allow",
            "find build -exec rm {} +": "allow",
            "rm -rf /home/user/other": "deny",
            "rm /etc/hosts": "deny",
            "find /etc -delete": "deny",
            "rm -rf /home/user/.slop-trash/x": "deny",
            "eval x": "deny",
        }
        for command, expected in cases.items():
            with self.subTest(command=command):
                self.assertEqual(core.check_shell(command, "bash", self.context()).kind, expected)

    def test_zones_and_messages(self):
        context = self.context()
        self.assertEqual(core.check_read("/home/user/.agent/skills/x/SKILL.md", context).kind, "allow")
        self.assertEqual(core.check_write("/home/user/.agent/config.json", context).kind, "deny")
        self.assertEqual(core.check_write("/home/user/.agent/sessions/s1/transcript.json", context).kind, "allow")
        decision = core.check_write("/etc/x", context)
        self.assertNotIn(".slop-trash", decision.reason)
        self.assertIn("/home/user/.agent/sessions/s1", decision.reason)
        decision = core.check_read("/etc/x", context)
        self.assertIn("/home/user/.agent, ", decision.reason)

    def test_trash_on_by_default(self):
        context = posix_ctx()
        self.assertTrue(context.trash)
        self.assertEqual(core.check_shell("rm -rf build", "bash", context).kind, "rewrite")


if __name__ == "__main__":
    unittest.main()
