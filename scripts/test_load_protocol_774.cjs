'use strict'
const test = require('node:test')
const assert = require('node:assert/strict')
const { summary, checkMemory } = require('./load-protocol-774.cjs')

test('nearest rank quantiles retain extreme joins and caller order', () => {
  const samples = Array.from({ length: 100 }, (_, i) => 100 - i)
  assert.deepEqual(summary(samples), { n: 100, p50: 50, p95: 95, p99: 99, max: 100 })
  assert.equal(samples[0], 100)
  assert.deepEqual(summary([]), { n: 0, p50: null, p95: null, p99: null, max: null })
  assert.equal(summary([7.123]).p99, 7.12)
})

test('memory margins include the threshold and fail one byte below', () => {
  for (const limit of [2, 4]) {
    checkMemory(limit * 1024 ** 3, limit)
    assert.throws(() => checkMemory(limit * 1024 ** 3 - 1, limit), /Free memory below/)
  }
})
