import type { SessionRequest } from './protocol'
import { TeamBoard } from './components/TeamBoard'
import { useState } from 'react'
import { useSession } from './session/useSession'
import { Sidebar, type View } from './components/Sidebar'
import { StartRunForm } from './components/StartRunForm'
import { StatusPill } from './components/StatusPill'
import { SessionHeader } from './components/SessionHeader'
import { UsageBadge } from './components/UsageBadge'
import { EventStream } from './components/EventStream'
import { ResultPanel } from './components/ResultPanel'
import { QuotaDashboard } from './components/QuotaDashboard'
import { ProvidersView } from './components/ProvidersView'
import { SettingsView } from './components/SettingsView'
import { TableView } from './table/TableView'

export function App() {
  const { state, start, startDemo, cancel, pause, resume, interject, reset } = useSession()
  const running = state.phase === 'running'
  const [view, setView] = useState<View>('run')

  const [room, setRoom] = useState<{ task: string; time: number } | null>(null)
  function launch(req: SessionRequest) {
    setRoom(req.kind === 'team' || req.kind === 'team_learn' ? { task: req.task, time: Date.now() } : null)
    if (req.kind === 'team' || req.kind === 'team_learn') setView('run')
    start(req)
  }
  const inRoom = room && view === 'run'
  return (
    <div className="shell">
      <Sidebar view={view} onSelect={setView} />
      <div className={inRoom ? 'app room-app' : 'app'}>
        <header className="app__bar">
          <span className="app__bar-title">{VIEW_TITLE[view]}</span>
          <div className="app__meta">
            <UsageBadge usage={state.usage} />
            <StatusPill phase={state.phase} connection={state.connection} />
          </div>
        </header>

        <main className="app__main">
          {inRoom && (
            <TeamBoard
              room={room}
              state={state}
              toggle={state.paused ? resume : pause}
              send={interject}
              cancel={cancel}
              close={() => {
                reset()
                setRoom(null)
              }}
            />
          )}
          {!room && view === 'run' && (
            <>
              <StartRunForm
                onStart={launch}
                onDemo={() => {
                  setRoom(null)
                  startDemo()
                }}
                onCancel={cancel}
                disabled={running}
              />
              <SessionHeader session={state.session} />
              <EventStream events={state.events} />
              <ResultPanel
                terminal={state.terminal}
                cancelled={state.cancelled}
                error={state.error}
                phase={state.phase}
                onReset={reset}
              />
            </>
          )}
          {view === 'table' && (
            <TableView
              state={state}
              onStart={launch}
              onDemo={() => {
                setRoom(null)
                startDemo()
              }}
              onCancel={cancel}
              onPause={pause}
              onResume={resume}
              onInterject={interject}
            />
          )}
          {view === 'usage' && <QuotaDashboard active={view === 'usage'} />}
          {view === 'providers' && <ProvidersView />}
          {view === 'settings' && <SettingsView />}
        </main>
      </div>
    </div>
  )
}

const VIEW_TITLE: Record<View, string> = {
  run: 'Build with a team',
  table: 'Live team',
  usage: 'Usage',
  providers: 'Providers',
  settings: 'Settings',
}
