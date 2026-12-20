// Isolated Java 1.21.11 loopback clients, launched by protocol-774.py load.
'use strict'
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { createRequire } = require('node:module')
const { setTimeout: delay } = require('node:timers/promises')
const { performance } = require('node:perf_hooks')

function summary (numbers) {
  const sorted = [...numbers].sort((a, b) => a - b)
  const percentile = p => sorted.length
    ? Number(sorted[Math.ceil(sorted.length * p) - 1].toFixed(2))
    : null
  return { n: sorted.length, p50: percentile(0.5), p95: percentile(0.95), p99: percentile(0.99), max: percentile(1) }
}

function checkMemory (free, minimumGiB) {
  if (free < minimumGiB * 1024 ** 3) throw new Error('Free memory below ' + minimumGiB + ' GiB')
}

function start (mc, port, index) {
  const began = performance.now()
  const username = 'Z774_' + index
  const client = mc.createClient({ username, host: '127.0.0.1', port, auth: 'offline',
    version: '1.21.11', keepAlive: false })
  const state = { username, chunks: 0, batches: 0, teleports: 0, registries: 0,
    moves: 0, keepalives: 0, peerMoves: 0, error: null, joinedMs: null, stagesMs: {} }
  // Only collect the first timestamp for each setup packet. No payloads are logged.
  for (const packet of ['compress', 'success', 'custom_payload', 'select_known_packs', 'registry_data',
    'tags', 'finish_configuration', 'login', 'position', 'map_chunk', 'chunk_batch_finished']) {
    client.once(packet, () => { state.stagesMs[packet] = Math.round(performance.now() - began) })
  }
  const columns = new Set()
  let stopping = false
  let login = false
  let compressed = false
  let tags = false
  let command
  const fail = reason => {
    if (!stopping && !state.error) state.error = String(reason).slice(0, 256)
  }
  client.on('end', reason => fail('Disconnected: ' + reason))
  client.on('error', fail)
  client.on('disconnect', p => fail(JSON.stringify(p.reason)))
  client.on('kick_disconnect', p => fail(JSON.stringify(p.reason)))
  client.on('compress', () => { compressed = true })
  client.on('tags', packet => { tags = packet.tags.length > 0 })
  client.on('registry_data', () => { state.registries++ })
  client.on('login', () => { login = true })
  client.on('position', ({ x, y, z, yaw, pitch, teleportId }) => {
    if (state.teleports++ || x !== 0.5 || y !== 64 || z !== 0.5) fail('Unexpected teleport')
    client.write('teleport_confirm', { teleportId })
    client.write('position_look', { x, y, z, yaw, pitch, flags: { onGround: false } })
  })
  client.on('map_chunk', p => {
    if (!p.chunkData.length || !p.skyLightMask.length) fail('Invalid chunk')
    columns.add(p.x + ',' + p.z)
    state.chunks++
  })
  client.on('chunk_batch_finished', ({ batchSize }) => {
    client.write('chunk_batch_received', { chunksPerTick: 8 })
    state.batches++
    if (!state.joinedMs) {
      if (!login || !compressed || !tags || !state.registries || state.teleports !== 1 ||
          batchSize !== 9 || columns.size !== 9 || state.chunks !== 9) return fail('Invalid play bootstrap')
      client.write('player_loaded', {})
      state.joinedMs = performance.now() - began
    }
  })
  client.on('keep_alive', ({ keepAliveId }) => {
    client.write('keep_alive', { keepAliveId })
    state.keepalives++
  })
  client.on('system_chat', p => {
    const text = p.content.value
    if (command && typeof text === 'string' && text.includes('TPS')) {
      state.tpsMs = performance.now() - command
      state.tps = text
      command = null
    }
  })
  for (const event of ['sync_entity_position', 'rel_entity_move', 'entity_move_look', 'entity_teleport']) {
    client.on(event, () => { state.peerMoves++ })
  }
  return {
    state,
    tick (step) {
      if (state.error || !state.joinedMs) return
      const x = 0.5 + 0.35 * Math.sin(step * 0.6 + index)
      client.write('position', { x, y: 64, z: 0.5, flags: { onGround: true } })
      client.write('tick_end', {})
      state.moves++
      if (step === 8 + (index % 10)) {
        command = performance.now()
        client.write('chat_command', { command: 'tps' })
      }
    },
    stop (clients) {
      if (!state.joinedMs) fail('Join timed out')
      if (!state.keepalives) fail('No Keep Alive')
      if (clients > 1 && !state.peerMoves) fail('No movement observed')
      if (!state.tps) fail('No TPS reply')
      state.rxBytes = client.socket?.bytesRead ?? 0
      state.txBytes = client.socket?.bytesWritten ?? 0
      state.endState = client.state
      stopping = true
      client.end()
    }
  }
}

async function main () {
  const [cache, portArg, countArg, secondsArg] = process.argv.slice(2)
  const port = Number(portArg)
  const count = Number(countArg)
  const seconds = Number(secondsArg)
  if (!Number.isInteger(port) || port < 1 || port > 65535 ||
      !Number.isInteger(count) || count < 1 || count > 250 ||
      !Number.isInteger(seconds) || seconds < 12 || seconds > 120) throw new Error('Invalid load bounds')
  checkMemory(os.freemem(), 4)
  let minimumFree = os.freemem()
  function watchMemory () {
    minimumFree = Math.min(minimumFree, os.freemem())
    checkMemory(minimumFree, 2)
  }
  const local = createRequire(path.join(cache, 'package.json'))
  const mc = local('minecraft-protocol')
  if (local('minecraft-data')('1.21.11').version.version !== 774) throw new Error('Unexpected protocol')
  const began = performance.now()
  const clients = []
  for (let index = 0; index < count; index++) {
    watchMemory()
    clients.push(start(mc, port, index))
    await delay(50)
  }
  const deadline = performance.now() + 30000
  while (clients.some(c => !c.state.error && !c.state.joinedMs) && performance.now() < deadline) {
    watchMemory()
    await delay(25)
  }
  const phase = performance.now()
  for (let step = 0; step < seconds * 2; step++) {
    watchMemory()
    for (const client of clients) client.tick(step)
    await delay(500)
  }
  const end = performance.now()
  for (const client of clients) client.stop(count)
  const states = clients.map(c => c.state)
  const sum = key => states.reduce((total, row) => total + row[key], 0)
  const timings = key => summary(states.map(row => row[key]).filter(Number.isFinite))
  const report = { protocol: 774, clients: count, seconds, totalSeconds: (end - began) / 1000,
    minSystemFreeMiB: Math.floor(minimumFree / 1024 ** 2), nodePeakRssMiB: Math.ceil(process.resourceUsage().maxRSS / 1024),
    movementSeconds: (end - phase) / 1000, successful: states.filter(s => !s.error).length,
    joined: states.filter(s => s.joinedMs).length, joinMs: timings('joinedMs'), tpsCommandMs: timings('tpsMs'),
    chunks: sum('chunks'), batches: sum('batches'), moves: sum('moves'), peerMoves: sum('peerMoves'),
    keepalives: sum('keepalives'), rxBytes: sum('rxBytes'), txBytes: sum('txBytes'),
    failures: states.filter(s => s.error).map(({ username, error }) => ({ username, error })) }
  fs.writeFileSync('load.json', JSON.stringify({ ...report, states }, null, 2))
  console.log(JSON.stringify(report))
  if (report.successful !== count) process.exitCode = 1
}

if (require.main === module) main().catch(error => {
  console.error(error)
  process.exit(1)
})
module.exports = { summary, checkMemory }
