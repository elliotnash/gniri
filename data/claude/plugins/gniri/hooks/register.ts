// SPDX-License-Identifier: GPL-3.0-or-later

// Keeps `gniri claude bridge` running beside the session: it tells gniri
// when a turn ends and how much of the plan's limits is used, and passes on
// the replies typed in gniri.

import type { EngineInterface, Register } from 'claude-code'

const GNIRI = 'gniri'

type Token = Awaited<ReturnType<EngineInterface['process']['open']>>['token']
type Order = { submit?: string; fill?: string }

let bridged: Token | undefined
let limits = ''

async function tell($: EngineInterface, report: unknown) {
  const token = bridged
  if (token === undefined) return
  try {
    await $.process.send({ token, text: `${JSON.stringify(report)}\n` })
  } catch {
    if (bridged === token) bridged = undefined
  }
}

async function obey($: EngineInterface, line: string) {
  let order: Order
  try {
    order = JSON.parse(line)
  } catch {
    return
  }
  if (typeof order.submit === 'string') {
    void $.prompt.submit({ text: order.submit, asUser: true })
  } else if (typeof order.fill === 'string') {
    await $.prompt.fill({ text: order.fill, mode: 'append' })
  }
}

async function bridge($: EngineInterface) {
  const env = await $.process.hookEnv()
  const pid = env.CLAUDE_PID
  if (!pid) return
  const { token } = await $.process.open({ argv: [GNIRI, 'claude', 'bridge', '--pid', pid], env })
  bridged = token
  let pending = ''
  try {
    for (;;) {
      const piece = await $.process.read({ token })
      if ('exit' in piece) break
      if (!('text' in piece) || piece.stream !== 'stdout') continue
      pending += piece.text
      for (let end = pending.indexOf('\n'); end >= 0; end = pending.indexOf('\n')) {
        const line = pending.slice(0, end)
        pending = pending.slice(end + 1)
        await obey($, line)
      }
    }
  } finally {
    if (bridged === token) bridged = undefined
  }
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    if (e.isInteractive && bridged === undefined) {
      void bridge($).catch(() => undefined)
    }
    return started
  })

  on('turn.complete', async ($, e, next) => {
    const result = await next(e)
    if (e.agentId === undefined) {
      void tell($, { turn: { answer: e.answer, reason: e.reason } })
    }
    return result
  })

  on('session.measure', async ($, e, next) => {
    const result = await next(e)
    const now = JSON.stringify(e.rateLimits ?? [])
    if (now !== '[]' && now !== limits) {
      limits = now
      void tell($, { measure: { rateLimits: e.rateLimits } })
    }
    return result
  })
}
