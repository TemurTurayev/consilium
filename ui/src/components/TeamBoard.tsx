import { useEffect, useRef, useState } from 'react'
import type { AgentEvent } from '../protocol'
import type { SessionState } from '../session/reducer'
import { EventRow } from './EventRow'
import './TeamBoard.css'

type Update = Extract<AgentEvent, { type: 'team_update' }>
type Line = { name: string; role: string; text: string; at?: number; id?: number; kind?: string }
export function board(events: AgentEvent[]) {
  const tasks = new Map<number, Update>()
  const chat: Line[] = []
  const criteria = new Map<number, string[]>()
  const checks = new Map<number, string>()
  const reasons = new Map<number, string>()
  for (const e of events) {
    const at = (e as AgentEvent & { received?: number }).received
    if (e.type === 'operator_note') chat.push({ name: 'You', role: 'Received', text: e.text, at })
    if (e.type !== 'team_update') continue
    const { id, status, owner, detail, title } = e
    if (status === 'criterion') {
      criteria.set(id, [...(criteria.get(id) ?? []), detail])
      continue
    }
    if (status === 'context' || status === 'skill') {
      chat.push({ name: owner, role: status === 'skill' ? 'Skill' : 'Context', text: detail, at, id, kind: status })
      continue
    }
    if (status === 'verification') {
      checks.set(id, detail.replace('_', ' '))
      continue
    }
    tasks.set(id, status === 'queued' ? { ...e, owner: '' } : e)
    if (status === 'queued') {
      const last = chat.at(-1)
      const text = '#' + id + '  ' + title
      if (last?.role === 'Conductor') last.text += '\n' + text
      else chat.push({ name: owner, role: 'Conductor', text: 'Work plan\n' + text, at })
      continue
    }
    const route = ['working', 'isolated', 'handoff'].includes(status)
    if (route) {
      reasons.set(id, detail)
      checks.delete(id)
    }
    const text = route
      ? (status === 'handoff'
          ? 'Taking over'
          : status === 'isolated'
            ? 'Working in isolation'
            : 'Working on') +
        ' · ' +
        title
      : detail
    chat.push({
      name: owner || 'Consilium',
      role: status === '→ conductor' ? 'To conductor' : 'Worker',
      text,
      at,
      id,
      kind: status,
    })
  }
  return { tasks: [...tasks.values()], chat, checks, reasons, criteria }
}
const clock = (time?: number) =>
  time ? new Date(time).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : ''
function identity(name: string) {
  const key = name.toLowerCase()
  if (key.includes('claude')) return ['✳', '#bc5636']
  if (key.includes('codex') || key.includes('gpt')) return ['⌘', '#087d70']
  if (key.includes('gemini')) return ['✦', '#4866cf']
  return [name.slice(0, 1).toUpperCase(), '#8656ad']
}
interface Props {
  room: { task: string; time: number }
  state: SessionState
  toggle: () => void
  send: (text: string) => void
  cancel: () => void
  close: () => void
}
export function TeamBoard({ room, state, toggle, send, cancel, close }: Props) {
  const [note, setNote] = useState('')
  const [full, setFull] = useState(false)
  const [open, setOpen] = useState(() => window.innerWidth > 1000)
  const [outbox, setOutbox] = useState<Line[]>([])
  const log = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const { tasks, chat, checks, reasons, criteria } = board(state.events)
  const running = state.phase === 'running' && state.connection !== 'closed'
  const ready = running && state.connection === 'open'
  const pending = [...outbox]
  for (const message of chat) {
    if (message.role !== 'Received') continue
    const index = pending.findIndex((m) => m.text === message.text && (m.at ?? 0) <= (message.at ?? 0))
    if (index >= 0) pending.splice(index, 1)
  }
  const received = outbox.length - pending.length
  const lines: Line[] = [
    { name: 'You', role: 'Brief', text: room.task, at: room.time },
    ...chat,
    ...pending,
  ]
  const done = tasks.filter((t) => t.status === 'done').length
  const end =
    state.error ||
    state.terminal?.failed ||
    state.terminal?.halted ||
    (state.cancelled ? 'Stopped' : state.terminal ? 'Run complete' : 'Disconnected')
  useEffect(() => {
    const el = log.current
    if (el) el.scrollTop = el.scrollHeight
  }, [lines.length, received, running, full, full ? state.events.length : 0])
  function reply(id: number) {
    setNote('#' + id + ' ' + note.replace(/^#\d+ /, ''))
    input.current?.focus()
  }
  function submit(text: string) {
    if (!text || !ready) return
    send(text)
    setOutbox((old) => [...old, { name: 'You', text, role: 'Sending', at: Date.now() }])
  }
  return (
    <section className="room">
      <header>
        <div>
          <strong>{full ? 'Full activity' : 'Team chat'}</strong>
          <small>
            {running
              ? state.paused
                ? 'Paused'
                : tasks.length
                  ? done + ' of ' + tasks.length + ' accepted'
                  : 'Planning…'
              : end}
          </small>
        </div>
        <button aria-pressed={full} onClick={() => setFull(!full)}>
          {full ? 'Chat' : 'Log'}
        </button>
        <button aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? 'Hide board' : 'Board · ' + tasks.length}
        </button>
        {running && (
          <>
            <button disabled={!ready} onClick={toggle}>
              {state.paused ? 'Resume' : 'Pause'}
            </button>
            <button disabled={!ready} onClick={cancel}>
              Stop
            </button>
          </>
        )}
      </header>
      <div className="room-body">
        <div className="conversation">
          <div role="log" ref={log}>
            {full ? (
              <div className="activity-feed">
                <p>{room.task}</p>
                {state.events.map((event, i) => (
                  <EventRow key={i} event={event} />
                ))}
              </div>
            ) : (
              lines.map(({ name, role, text, id, at, kind }, i) => {
                const own = ['Received', 'Brief', 'Sending'].includes(role)
                const [symbol, color] = identity(name)
                const risk = kind === '→ conductor' || kind === 'blocked'
                if (kind === 'done')
                  return (
                    <div className="milestone" key={i}>
                      ✓ #{id} accepted · {clock(at)}
                    </div>
                  )
                return (
                  <div key={i} className={'chat-line ' + (own ? 'mine' : '')}>
                    {!own && (
                      <span className="portrait" style={{ background: color }}>
                        {symbol}
                      </span>
                    )}
                    <article className={risk ? 'risk' : ''}>
                      <div>
                        <b style={own ? {} : { color }}>{name}</b>{' '}
                        <small>
                          {role === 'Sending'
                            ? running
                              ? 'Waiting for checkpoint'
                              : 'Unconfirmed'
                            : role === 'Received'
                              ? '✓✓ Received'
                              : role}
                        </small>
                      </div>
                      <div>{text}</div>
                      <footer>
                        {id !== undefined && (
                          <button
                            disabled={!ready}
                            title="Reply about this task"
                            onClick={() => reply(id)}
                          >
                            ↩ #{id}
                          </button>
                        )}
                        <time>{clock(at)}</time>
                      </footer>
                    </article>
                  </div>
                )
              })
            )}
          </div>
          {running ? (
            <form
              onSubmit={(e) => {
                e.preventDefault()
                const text = note.trim()
                if (!text || !ready) return
                submit(text)
                setNote('')
              }}
            >
              <input
                ref={input}
                aria-label="Team note"
                maxLength={400}
                value={note}
                onChange={(e) => setNote(e.target.value)}
                placeholder="Message at next checkpoint…"
              />
              <button disabled={!ready || !note.trim()}>Send ↑</button>
            </form>
          ) : (
            <button className="return" onClick={close}>
              Back to Build
            </button>
          )}
        </div>
        {open && (
          <aside>
            <strong>Task board</strong>
            <progress value={done} max={tasks.length || 1} />
            <small>
              Run tokens · {state.usage.inputTokens.toLocaleString()} in /{' '}
              {state.usage.outputTokens.toLocaleString()} out
            </small>
            {tasks.map((t) => (
              <section key={t.id}>
                <small>
                  #{t.id} · {running || ['done', 'blocked'].includes(t.status) ? t.status : 'stopped'}
                </small>
                <strong>{t.title}</strong>
                <div>{t.owner || 'Unassigned'}</div>
                <small>Checks · {checks.get(t.id) || 'pending'}</small>
                {criteria.has(t.id) && (
                  <details>
                    <summary>Acceptance criteria</summary>
                    <ol>
                      {criteria.get(t.id)?.map((item, i) => (
                        <li key={i}>{item}</li>
                      ))}
                    </ol>
                  </details>
                )}
                {reasons.has(t.id) && (
                  <details>
                    <summary>Why this owner?</summary>
                    {reasons.get(t.id)}
                  </details>
                )}
                {ready && t.status !== 'done' && (
                  <button
                    onClick={() => {
                      reply(t.id)
                      if (window.innerWidth <= 1000) setOpen(false)
                    }}
                  >
                    Reply ↩
                  </button>
                )}
                {ready && t.status === 'isolated' && (
                  <button
                    title="Request a different worker before integration"
                    onClick={() => submit('#' + t.id + ' /handoff')}
                  >
                    Request handoff
                  </button>
                )}
              </section>
            ))}
          </aside>
        )}
      </div>
    </section>
  )
}
