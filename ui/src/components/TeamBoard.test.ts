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

it('explains expanded context without changing the owner or status', () => {
  const task = {
    type: 'team_update' as const,
    id: 5,
    title: 'Export',
    status: 'working',
    owner: 'codex',
    detail: 'low usage',
  }
  const state = board([
    task,
    {
      ...task,
      owner: 'Consilium',
      status: 'context',
      detail: 'Expanded allowed context: risk or ambiguity',
    },
  ])
  expect(state.tasks).toEqual([task])
  expect(state.chat.at(-1)?.text).toContain('risk or ambiguity')
})

it('retains the original criteria across handoff without showing them as passed checks', () => {
  const task = {
    type: 'team_update' as const,
    id: 8,
    title: 'Price',
    status: 'criterion',
    owner: 'planner',
    detail: '5 rounds to 1',
  }
  const state = board([
    task,
    { ...task, owner: 'a', status: 'working' },
    { ...task, owner: 'b', status: 'handoff' },
  ])
  expect(state.criteria.get(8)).toEqual(['5 rounds to 1'])
  expect(state.tasks[0].owner).toBe('b')
  expect(state.checks.has(8)).toBe(false)
})
it('explains skill decisions without changing the owner or status', () => {
  const task = {
    type: 'team_update' as const,
    id: 5,
    title: 'Export',
    status: 'done',
    owner: 'codex',
    detail: 'low usage',
  }
  const state = board([
    task,
    {
      ...task,
      owner: 'Consilium',
      status: 'skill',
      detail: 'Retained v0',
    },
  ])
  expect(state.tasks).toEqual([task])
  expect(state.chat.at(-1)?.text).toContain('Retained v0')
})
