import type { EngineInterface, Register, SessionCost } from 'claude-code'

// The Cost File: Claude Code's running session cost, rewritten whenever it grows,
// so a reader sees it while the session is still open. The format is in README.md.

const SESSION_ID = /^[A-Za-z0-9_-]{1,128}$/

export const register: Register = on => {
  // A resumed session starts with the cost Claude Code restored, which may be
  // less than a run that never saved its own wrote: write it at once, $0 too,
  // and $0 where this host keeps no cost, so no earlier figure outlives it.
  on('session.start', async ($, e, next) => {
    const result = await next(e)
    const cost = (await $.session.usage()).cost ?? { usd: 0 }
    await writeCostFile($, cost, true).catch(() => undefined)

    return result
  })

  on('session.measure', async ($, e, next) => {
    if (e.changed.includes('cost')) {
      await writeCostFile($, e.cost, false).catch(() => undefined)
    }

    return next(e)
  })
}

/**
 * The Cost File's content, or null when there is nothing to record: no cost
 * ledger, a session id a file name cannot hold, or $0 outside session start.
 */
export function costFileText(
  sessionId: string,
  cost: SessionCost | undefined,
  nowMs: number,
  isStart = false,
): string | null {
  if (cost === undefined || !SESSION_ID.test(sessionId)) {
    return null
  }
  if (!(cost.usd > 0) && !(isStart && cost.usd === 0)) {
    return null
  }
  const line = {
    v: 1,
    t: nowMs / 1000,
    runtime: 'claude',
    session_id: sessionId,
    usd: cost.usd,
    ...(cost.hasUnknownPrice === true ? { has_unknown_price: true } : {}),
  }

  return `${JSON.stringify(line)}\n`
}

/** `~/.nuff-pulse/sessions`, in the same home as the hook script's Pulse Files. */
export function sessionsDir(sysname: string, userProfile: string | undefined, home: string | undefined): string | null {
  const root = sysname === 'Windows_NT' ? (userProfile ?? home) : home
  if (root === undefined || root === '') {
    return null
  }
  const sep = sysname === 'Windows_NT' ? '\\' : '/'

  return `${root.replace(/[\\/]+$/, '')}${sep}.nuff-pulse${sep}sessions`
}

async function writeCostFile($: EngineInterface, cost: SessionCost | undefined, isStart: boolean): Promise<void> {
  const sessionId = await $.session.id()
  const text = costFileText(sessionId, cost, await $.clock.now(), isStart)
  if (text === null) {
    return
  }
  const { sysname } = await $.session.machine()
  const dir = sessionsDir(sysname, await $.env.get('USERPROFILE'), await $.env.get('HOME'))
  if (dir === null) {
    return
  }
  const sep = sysname === 'Windows_NT' ? '\\' : '/'
  await $.fs.write(`${dir}${sep}claude-${sessionId}.cost.json`, text)
}
