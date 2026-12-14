export default function activate(orca) {
  orca.commands.register('horon.start', (_, { signal }) => openSession(orca.host, 'horon', signal))
  orca.commands.register('horon.continue', (_, { signal }) =>
    openSession(orca.host, 'horon --continue', signal)
  )
}

async function openSession(host, command, signal) {
  const workspace = await host.call('workspace.readContext', {}, { signal })
  if (!workspace) throw new Error('Open a workspace before starting Horon.')
  if (!workspace.workspaceId) throw new Error('Update Orca to use Horon with host API 1.7 or later.')

  const { terminalId } = await host.call('terminal.create', {
    workspaceId: workspace.workspaceId,
    title: 'Horon',
    command
  }, { signal })

  // Creation has already succeeded. Retrying it would start a second session.
  const manualFocus = 'Terminal created. Select the Horon tab in your workspace.'
  try {
    const { focused } = await host.call('terminal.focus', { terminalId }, { signal })
    return focused ? 'Opened the Horon terminal.' : manualFocus
  } catch (error) {
    if (signal.aborted) throw error
    return manualFocus
  }
}
