"""Writes tests/fixtures/freehand/: real FreeHand session folders, made by running FreeHand against the fake model
service of its own test suite, with free text replaced by <str:N>.

    python3 tools/fixtures_freehand.py <FreeHand checkout>

Runs on Linux or macOS (FreeHand runs bash). Cases: `turn` (two interactive turns, the first with a bash call, then
a title), `interrupt` (a turn stopped during a bash call), `error` (the model service fails), `headless` (a
`freehand -p`-style run with task.md). The person's words in the synthetic prompts are kept; FreeHand's context
block before them, replies, summaries, command outputs and paths are not.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import sys
import tempfile
import threading
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "tests" / "fixtures" / "freehand"
PRICING = {"input": 1e-5, "cached_input": 1e-6, "output": 5e-5}
FREE = {"text", "summary", "output", "error"}


def generate(fh: Path, tmp: Path) -> dict[str, Path]:
    os.environ["FREEHAND_HOME"] = str(tmp / "home")
    sys.path[:0] = [str(fh / "tests"), str(fh / "src")]
    from fakes import FakeResponses, call, load_runtime, say  # FreeHand's test helpers
    from freehand import session

    work = tmp / "work"
    work.mkdir()
    ctx = session.context_block(work, project=False)
    made: dict[str, Path] = {}

    def new(url: str, interactive: bool):
        d = session.create(work, interactive=interactive, overrides={
            "provider": "openai-responses", "api_base": url, "model": "fake", "auth": "none",
            "context_window": 400000, "retry_budget_s": 0, "reasoning_effort": "high", "pricing_per_token": PRICING})
        cfg = json.loads((d / "config.json").read_text())
        cfg.update(api_key_env=None, auth="none")
        (d / "config.json").write_text(json.dumps(cfg, indent=1) + "\n")
        agent = load_runtime(d).Agent(d)
        if interactive:
            agent.start()
        else:
            (d / "task.md").write_text(ctx + "Write the release notes\nfor 1.4\n", encoding="utf-8")
        return d, agent

    def case(name, script, run, interactive=True):
        srv = FakeResponses(script)
        try:
            d, agent = new(srv.url, interactive)
            run(d, agent)
        finally:
            srv.close()
        made[name] = d

    def turn(d, a):
        a.submit(ctx + "Create hello.txt\ncontaining hello.")
        session.set_title(d, "Hello file")
        a.submit("Now say bye")

    def interrupt(d, a):
        threading.Timer(1.0, a.cancel).start()
        try:
            a.submit(ctx + "Sleep a while")
        except Exception:  # the runtime's Cancelled
            pass

    def boom(body):
        raise RuntimeError("the fake service drops the connection")

    case("turn", [[call("bash", 1, command="echo hello > hello.txt")], [say("Created.")], [say("Bye.")]], turn)
    case("interrupt", [[call("bash", 1, command="sleep 5")], [say("never")]], interrupt)
    case("error", [boom] * 4, lambda d, a: a.submit(ctx + "Fail please"))
    case("headless", [[call("bash", 1, command="git log --oneline -5")], [say("Notes written.")]],
         lambda d, a: a.run(), interactive=False)
    return made


def sanitize(made: dict[str, Path], tmp: Path) -> None:
    def path(s):
        return s.replace(str(tmp), "/home/me") if isinstance(s, str) else s

    def blank(s: str) -> str:
        return f"<str:{len(s)}>"

    def prompt(s: str) -> str:
        return re.sub(r"<context>.*</context>", lambda m: "<context>" + blank(m.group(0)) + "</context>", s,
                      flags=re.S)

    shutil.rmtree(OUT, ignore_errors=True)
    for name, d in made.items():
        o = OUT / name
        (o / ".state").mkdir(parents=True)
        (o / "log").mkdir()
        info = {k: path(v) for k, v in json.loads((d / "session.json").read_text()).items()}
        (o / "session.json").write_text(json.dumps(info, indent=1) + "\n")
        cfg = json.loads((d / "config.json").read_text())
        cfg.update(api_base=blank(cfg["api_base"]), workdir=path(cfg["workdir"]))
        (o / "config.json").write_text(json.dumps(cfg, indent=1) + "\n")
        meta = json.loads((d / ".state" / "meta.json").read_text())
        if isinstance(meta.get("finish_summary"), str):
            meta["finish_summary"] = blank(meta["finish_summary"])
        (o / ".state" / "meta.json").write_text(json.dumps(meta, indent=1) + "\n")
        lines = []
        for line in (d / "log" / "journal.jsonl").read_text().splitlines():
            r = json.loads(line)
            for k, v in list(r.items()):
                if k == "text" and r["kind"] == "user":
                    r[k] = prompt(v)
                elif k in FREE and isinstance(v, str):
                    r[k] = blank(v)
            lines.append(json.dumps(r, ensure_ascii=False))
        (o / "log" / "journal.jsonl").write_text("\n".join(lines) + "\n")
        if (d / "task.md").exists():
            (o / "task.md").write_text(prompt((d / "task.md").read_text()))
        print(name, info["id"])


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t).resolve()
        sanitize(generate(Path(sys.argv[1]).resolve(), tmp), tmp)


if __name__ == "__main__":
    main()
