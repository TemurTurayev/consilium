import { expect, it } from 'vitest'
import { board } from './TeamBoard'

it('shows only the current owner and retains the handoff and operator note', () => {
  const task = {
    type: 'team_update' as const,
    id: 2,
    title: 'Parser',
    owner: 'a',
    status: 'blocked',
    detail: 'Missing input',
  }
  const state = board([
    task,
    { type: 'operator_note', text: 'Retry' },
    { ...task, owner: 'b', status: 'handoff' },
  ])
  expect(state.tasks.map((t) => t.owner)).toEqual(['b'])
  expect(state.chat).toHaveLength(3)
  expect(state.chat[1].text).toContain('Retry')
})
