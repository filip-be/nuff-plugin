import { expect, mock, test } from 'claude-code/testing'
import type { On, SessionCost } from 'claude-code'
import type { Engine } from 'claude-code/testing'

import { costFileText, sessionsDir } from '../hooks/cost'

const T0 = 1_700_000_000_000

type World = {
  usd?: number
  hasUnknownPrice?: true
  sysname?: string
  env?: Record<string, string>
  id?: string
  failWrite?: boolean
}

// The engine beneath the plugin: a session whose usage costs `usd`, a clock at
// T0, and every `$.fs.write` recorded instead of written.
function engine(on: On, world: World = {}) {
  mock.clock(on, { now: T0 })
  mock.env(on, world.env ?? { USERPROFILE: 'C:\\Users\\me', HOME: '/c/Users/me' })
  const writes: { path: string; text: string }[] = []
  const cost = (): SessionCost | undefined =>
    world.usd === undefined
      ? undefined
      : { usd: world.usd, ...(world.hasUnknownPrice ? { hasUnknownPrice: world.hasUnknownPrice } : {}) }

  on('session.id', () => ({ value: world.id ?? 'abc-1' }))
  on('session.machine', () => ({
    value: { sysname: world.sysname ?? 'Windows_NT', release: '10', machine: 'x86_64', packageManagers: [], runtimes: [] },
  }))
  on('session.usage', () => ({
    value: { startedAt: T0, context: { window: 1_000_000 }, rateLimits: [], ...(cost() === undefined ? {} : { cost: cost() }) },
  }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.measure', (_, e) => ({ changed: e.changed }))
  on('fs.write', (_, e) => {
    if (world.failWrite === true) {
      throw new Error('EACCES')
    }
    writes.push({ path: e.path, text: e.text })

    return { value: undefined }
  })

  return { writes }
}

async function start($: Engine) {
  await $.session.start({ cwd: '/', surface: 'desktop', isInteractive: true })
}

async function measure($: Engine, usd: number, changed: ('context' | 'cost')[] = ['cost']) {
  await $.session.measure({ context: { window: 1_000_000 }, rateLimits: [], cost: { usd }, changed })
}

test('a resumed session writes its cost at start', async ($, on) => {
  const { writes } = engine(on, { usd: 1.5 })
  await start($)

  expect(writes).toEqual([
    {
      path: 'C:\\Users\\me\\.nuff-pulse\\sessions\\claude-abc-1.cost.json',
      text: '{"v":1,"t":1700000000,"runtime":"claude","session_id":"abc-1","usd":1.5}\n',
    },
  ])
})

test('session start writes $0 too, replacing what an unsaved earlier run left', async ($, on) => {
  const { writes } = engine(on, { usd: 0 })
  await start($)

  expect(writes.map(w => JSON.parse(w.text).usd)).toEqual([0])
})

test('a session with no cost ledger writes $0 at start, then nothing', async ($, on) => {
  const { writes } = engine(on)
  await start($)
  await $.session.measure({ context: { window: 1_000_000 }, rateLimits: [], changed: ['cost'] })

  expect(writes.map(w => JSON.parse(w.text).usd)).toEqual([0])
})

test('the file is rewritten each time the cost grows, not when only the context moves', async ($, on) => {
  const { writes } = engine(on)
  await start($)
  await measure($, 0.25)
  await measure($, 0.25, ['context'])
  await measure($, 0.75, ['context', 'cost'])

  // The first write is session start's $0.
  expect(writes.map(w => JSON.parse(w.text).usd)).toEqual([0, 0.25, 0.75])
})

test('an unknown price is flagged', async ($, on) => {
  const { writes } = engine(on, { usd: 2, hasUnknownPrice: true })
  await start($)

  expect(JSON.parse(writes[0]?.text ?? '{}').has_unknown_price).toBe(true)
})

test('Linux and WSL write under HOME', async ($, on) => {
  const { writes } = engine(on, { usd: 1, sysname: 'Linux', env: { HOME: '/home/me/' } })
  await start($)

  // The test engine resolves the path on the machine running the test.
  expect(writes[0]?.path.replace(/\\/g, '/').endsWith('/home/me/.nuff-pulse/sessions/claude-abc-1.cost.json')).toBe(true)
})

test('a failed write does not fail the hook', async ($, on) => {
  engine(on, { usd: 1, failWrite: true })
  await start($)
  await measure($, 2)
})

test('costFileText refuses what a reader could not use', () => {
  expect(costFileText('abc', undefined, T0)).toBeNull()
  expect(costFileText('abc', { usd: 0 }, T0)).toBeNull()
  expect(costFileText('abc', { usd: 0 }, T0, true)).toBe('{"v":1,"t":1700000000,"runtime":"claude","session_id":"abc","usd":0}\n')
  expect(costFileText('abc', { usd: Number.NaN }, T0, true)).toBeNull()
  expect(costFileText('../x', { usd: 1 }, T0)).toBeNull()
  expect(costFileText('abc', { usd: 1 }, T0)).toBe('{"v":1,"t":1700000000,"runtime":"claude","session_id":"abc","usd":1}\n')
})

test('sessionsDir follows the home the hook script uses', () => {
  expect(sessionsDir('Windows_NT', 'C:\\Users\\me', undefined)).toBe('C:\\Users\\me\\.nuff-pulse\\sessions')
  expect(sessionsDir('Windows_NT', undefined, 'C:\\Users\\me\\')).toBe('C:\\Users\\me\\.nuff-pulse\\sessions')
  expect(sessionsDir('Darwin', 'ignored', '/Users/me')).toBe('/Users/me/.nuff-pulse/sessions')
  expect(sessionsDir('Linux', undefined, undefined)).toBeNull()
})
