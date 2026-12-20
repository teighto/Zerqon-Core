// Launched by protocol-774.py test. Decode the translated connection independently
// with PrismarineJS, including all item components and registry entry names.
'use strict'
const assert = require('node:assert/strict')
const path = require('node:path')
const { createRequire } = require('node:module')
const { setTimeout: delay } = require('node:timers/promises')
const [cache, port, mode, username, amount] = process.argv.slice(2)
const local = createRequire(path.join(cache, 'package.json'))
const mc = local('minecraft-protocol')
const version = '1.21.11'
const data = local('minecraft-data')(version)
const count = Number(amount)
const options = { host: '127.0.0.1', port: Number(port), version, auth: 'offline', username }
const swordId = data.itemsByName.diamond_sword.id
const bookId = data.itemsByName.enchanted_book.id
const expected = Array.from({ length: count }, (_, n) => 'test:e' + n).sort()
let stage = 'starting'
let session
let done = false

function fail (error) {
  console.error(stage, error)
  process.exit(1)
}

// Section 0 is below the build limit. Index packed nibbles by local Y, Z, X.
function checkTorch (x, packet, lit) {
  const mask = Number(packet.blockLightMask[0] ?? 0)
  const empty = Number(packet.emptyBlockLightMask[0] ?? 0)
  assert.equal(mask & empty, 0)
  const sections = new Map()
  for (let section = 0; section < 26; section++) {
    if (mask & (1 << section)) {
      const bytes = packet.blockLight[sections.size]
      assert.equal(bytes.length, 2048)
      sections.set(section, bytes)
    }
  }
  assert.equal(sections.size, packet.blockLight.length)
  for (const y of [79, 80]) {
    const section = 1 + Math.floor((y + 64) / 16)
    if (!lit) {
      assert.ok(empty & (1 << section))
      continue
    }
    const idx = (y & 15) * 256 + 8 * 16 + (x & 15)
    const value = (sections.get(section)[idx >> 1] >> (4 * (idx & 1))) & 15
    assert.equal(value, 14 - (x + 1) - (y - 79))
  }
}

async function run () {
  assert.equal(data.version.version, 774)
  stage = 'status'
  let status
  for (let i = 0; i < 10; i++) {
    try {
      status = await mc.ping({ ...options, closeTimeout: 5000 })
      break
    } catch (error) {
      if (error.code !== 'ECONNREFUSED' || i === 9) throw error
      await delay(100)
    }
  }
  assert.equal(status.version.protocol, 774)
  assert.ok(Number.isFinite(status.latency))
  stage = 'login'
  session = mc.createClient(options)
  session.on('end', reason => { if (!done) fail(reason) })
  session.on('error', fail)
  session.on('disconnect', fail)
  session.on('kick_disconnect', fail)
  let registries = 0
  let enchantments
  let chunks = 0
  let position = false
  let loaded = false
  let inventory
  let xp
  let experiencePackets = 0
  let display
  let overlay
  let rejections = 0
  let anvil = false
  let menu
  let compressed = false
  let tags = false
  const columns = new Set()
  const relit = new Set()
  session.on('compress', () => { compressed = true })
  session.on('tags', packet => { tags = packet.tags.length > 0 })
  session.on('registry_data', packet => {
    registries++
    if (packet.id === 'minecraft:enchantment') enchantments = packet.entries.map(e => e.key)
  })
  session.on('login', () => {
    stage = 'play'
    assert.ok(compressed && tags)
    assert.deepEqual(enchantments.filter(key => key.startsWith('test:')).sort(), expected)
  })
  session.on('position', packet => {
    assert.deepEqual([packet.x, packet.y, packet.z], [0.5, 64, 0.5])
    position = true
    session.write('teleport_confirm', { teleportId: packet.teleportId })
    // Vanilla sends both. The adapter needs coordinates and rotation to
    // construct the single 777 teleport acknowledgement.
    const { x, y, z, yaw, pitch } = packet
    session.write('position_look', { x, y, z, yaw, pitch, flags: { onGround: false } })
  })
  session.on('map_chunk', packet => {
    assert.ok(packet.chunkData.length && packet.skyLightMask.length)
    if ([-1, 0].includes(packet.x) && packet.z === 0) {
      checkTorch(packet.x, packet, mode === 'restart')
      columns.add(packet.x)
    }
    chunks++
  })
  session.on('update_light', packet => {
    if ([-1, 0].includes(packet.chunkX) && packet.chunkZ === 0 && relit.size < 2) {
      checkTorch(packet.chunkX, packet, mode === 'anvil')
      relit.add(packet.chunkX)
    }
  })
  session.on('chunk_batch_finished', packet => {
    session.write('chunk_batch_received', { chunksPerTick: 8 })
    if (!loaded) {
      assert.ok(position)
      assert.equal(columns.size, 2)
      assert.equal(chunks, 9)
      assert.equal(packet.batchSize, chunks)
      session.write('player_loaded', {})
      loaded = true
      console.log('Received chunks', { mode, chunks, registries, compressed, tags })
    }
  })
  session.on('block_change', ({ location, type }) => {
    if (location.x === 2 && location.y === 64 && location.z === 0) {
      assert.equal(data.blocksByStateId[type].name, 'anvil')
      anvil = true
    }
  })
  session.on('window_items', packet => { inventory = packet })
  session.on('experience', packet => {
    xp = packet.level
    experiencePackets++
  })
  session.on('open_window', packet => {
    assert.equal(packet.inventoryType, 8)
    menu = packet.windowId
  })
  session.on('craft_progress_bar', packet => {
    if (packet.windowId === menu && packet.property === 0) display = packet.value
  })
  session.on('system_chat', packet => {
    const text = JSON.stringify(packet.content)
    if (text.includes('Inventory action rejected')) rejections++
    if (packet.isActionBar) {
      const price = text.match(/Anvil cost: (\d+) levels/)
      if (price) overlay = Number(price[1])
    }
  })

  async function until (description, condition) {
    stage = description
    for (let i = 0; i < 500; i++) {
      if (condition()) return
      await delay(20)
    }
    fail({ xp, anvil, menu, display, overlay, window: inventory?.windowId,
      items: inventory?.items.map(i => i.itemId || 0) })
  }
  function checkStack (item, type) {
    assert.equal(item.itemCount, 1)
    assert.equal(item.itemId, type === 'stored_enchantments' ? bookId : swordId)
    const entries = item.components.find(c => c.type === type).data.enchantments
    assert.ok(entries.every(e => e.level === 1))
    assert.deepEqual(entries.map(e => enchantments[e.id]).sort(), expected)
  }
  function shiftClick (slot) {
    session.write('window_click', { windowId: menu, stateId: inventory.stateId, slot,
      mouseButton: 0, mode: 1, changedSlots: [], cursorItem: null })
  }
  await until('waiting for chunks', () => loaded && inventory)
  await until('waiting for both light updates', () => relit.size === 2)
  console.log('Verified light', mode === 'anvil' ? 'torch set' : 'torch removed')
  if (mode === 'anvil') {
    await until('waiting for grants', () => anvil && xp === 50 && inventory.items[37]?.itemId === bookId)
    checkStack(inventory.items[37], 'stored_enchantments')
    session.write('block_place', { hand: 0, location: { x: 2, y: 64, z: 0 }, direction: 1,
      cursorX: 0.5, cursorY: 1, cursorZ: 0.5, insideBlock: false, worldBorderHit: false, sequence: 1 })
    await until('opening anvil', () => menu && inventory.windowId === menu)
    assert.equal(inventory.items[30].itemId, swordId)
    assert.equal(inventory.items[31].itemId, bookId)
    shiftClick(30)
    await until('moving sword', () => inventory.items[0]?.itemId === swordId)
    shiftClick(31)
    await until('checking price and preview', () => display === 39 && overlay === 100 && inventory.items[2]?.itemId === swordId)
    assert.equal(xp, 50)
    checkStack(inventory.items[2], 'enchantments')
    assert.ok(JSON.stringify(inventory.items[2].components.find(c => c.type === 'lore')?.data)?.includes('Anvil cost: 100 levels'))
    const preview = inventory.items
    session.write('name_item', { name: 'Клинок' })
    await until('rename preview', () => overlay === 101)
    const name = inventory.items[2].components.find(c => c.type === 'custom_name')
    assert.ok(JSON.stringify(name.data).includes('Клинок'))
    session.write('name_item', { name: '' })
    await until('clear name', () => overlay === 100)
    assert.deepEqual(inventory.items, preview)
    assert.equal(rejections, 0)
    const before = experiencePackets
    shiftClick(2)
    await until('waiting for resync', () => rejections === 1 && experiencePackets > before)
    assert.equal(xp, 50)
    assert.deepEqual(inventory.items, preview)
    console.log('Insufficient XP rejected, inputs and preview unchanged')
    await until('waiting for levels', () => xp === 110)
    const funded = experiencePackets
    // Both requests use the same state ID. The second must never spend again.
    shiftClick(2)
    shiftClick(2)
    await until('paying levels', () => rejections === 2 && experiencePackets >= funded + 2 && xp === 10 && inventory.items[2].itemCount === 0)
    assert.ok(inventory.items.slice(0, 3).every(i => i.itemCount === 0))
    console.log('Repeated click debited exactly 100 levels')
    session.write('close_window', { windowId: menu })
  }
  await until('checking player inventory', () => inventory.windowId === 0 && xp === 10)
  const nonempty = inventory.items.filter(i => i.itemCount)
  assert.equal(nonempty.length, 1)
  assert.equal(inventory.carriedItem.itemCount, 0)
  checkStack(nonempty[0], 'enchantments')
  assert.ok(!nonempty[0].components.some(c => c.type === 'lore'), 'preview price must not persist')
  console.log('PASS', { mode, xp, enchantments: count })
  done = true
  session.end()
}

run().catch(fail)
