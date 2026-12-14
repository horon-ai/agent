import assert from 'node:assert/strict'
import { test } from 'node:test'
import { mockHost, mountWorker } from 'orca/testing'
import manifest from './orca-plugin.json' with { type: 'json' }

const worker = await import(`./${manifest.main}`)
const workspace = { workspaceId: 'folder:demo', displayName: 'Demo', branch: 'dev', terminals: [] }

async function setup(t, results = {}) {
  const host = mockHost({
    capabilities: manifest.capabilities.map(({ kind }) => kind),
    results: {
      'workspace.readContext': workspace,
      'terminal.create': { terminalId: 'term-42' },
      'terminal.focus': { focused: true },
      ...results
    }
  })
  const plugin = await mountWorker(worker, {
    host,
    commands: manifest.contributes.commands.map(({ id }) => id)
  })
  t.after(() => plugin.deactivate())
  return plugin
}

for (const [id, command] of [['horon.start', 'horon'], ['horon.continue', 'horon --continue']]) {
  test(`${id} runs a fixed command in a new terminal of the focused workspace`, async t => {
    const plugin = await setup(t)
    await plugin.command(id, { command: 'echo unexpected', workspaceId: 'other' })
    assert.deepEqual(plugin.host.callsOf('terminal.create'), [
      { workspaceId: 'folder:demo', title: 'Horon', command }
    ])
    assert.deepEqual(plugin.host.callsOf('terminal.focus'), [{ terminalId: 'term-42' }])
    assert.deepEqual(plugin.refusals, [])
  })
}

test('losing the workspace or its identity never launches in a fallback directory', async t => {
  const plugin = await setup(t, { 'workspace.readContext': null })
  await assert.rejects(plugin.command('horon.start'), /Open a workspace/)
  plugin.host.respond('workspace.readContext', { branch: 'dev', displayName: 'Demo', terminals: [] })
  await assert.rejects(plugin.command('horon.continue'), /Update Orca/)
  assert.deepEqual(plugin.host.callsOf('terminal.create'), [])
})

test('terminal creation errors reach the user without focusing another tab', async t => {
  const plugin = await setup(t, { 'terminal.create': () => { throw new Error('offline') } })
  await assert.rejects(plugin.command('horon.start'), /offline/)
  assert.deepEqual(plugin.host.callsOf('terminal.focus'), [])
})

for (const [reason, response] of [
  ['focus moved', { focused: false }],
  ['focus unavailable', () => { throw new Error('unavailable') }]
]) {
  test(`${reason} directs the user to the existing tab without launching twice`, async t => {
    const plugin = await setup(t, { 'terminal.focus': response })
    assert.match(await plugin.command('horon.continue'), /Select the Horon tab/)
    assert.equal(plugin.host.callsOf('terminal.create').length, 1)
  })
}
