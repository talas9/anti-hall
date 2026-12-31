'use strict';
// A "must be" that states an order of work or a joint action is a requirement, not a guess; an inference in the same words stays held.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
const ahHost = new Proxy({}, { get: () => () => null });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, metric() {}, log() {}, advisory() {}, env: { get: () => null },
  settings: { bool: (k) => get(k).default !== false, skipped: () => false },
});
vm.runInContext(host.read('speculation-guard.js'), ctx);
const hit = (t) => ctx.sgHit(t);

test('a requirement is not held', () => {
  for (const t of [
    'Its changes must be in our branch first, or our deploy would remove them.',
    'The fix must be in main first.',
    'This code runs in two functions. Both must be deployed together, otherwise the second one keeps the old behaviour.',
    'The library must be released first.',
  ]) assert.equal(hit(t), null, t);
});

test('an inference in the same words stays held', () => {
  for (const t of [
    'The cause must be the cache.',
    'The bug must be in our branch.',
    'The bug must be in the first call.',
    'It must be cached.',
    'The old build must be deployed on the server.',
    'Both must be broken together.',
    'Both must be deployed together because the hashes match.',
    'The fix must be in the branch first, since the log shows it.',
    'It should be deployed together.',
  ]) assert.notEqual(hit(t), null, t);
});

test('an earlier statement called only a guess is taken back, not made', () => {
  for (const t of [
    'I haven\'t priced it yet, so "it should be cheap" was my guess. The worker looks up the price now.',
    'That was my guess.', 'That was only my guess, not a measurement.', 'Those two were just my guess.', 'The cache was **my guess**, and it was wrong.',
  ]) assert.equal(hit(t.replace(/"[^"]*"/g, '')), null, t);
  for (const t of [
    'My guess is the cache.', 'It was the cache, my guess.', 'It was my guess that the cache is full.', 'It was my guess: the cache is full.', 'So my guess was the cache.',
    'That was my guess; it is probably the cache.', 'That was my guess. It must be the cache.',
  ]) assert.notEqual(hit(t), null, t);
});

test('a must-be with a design property of a hardware part is a requirement', () => {
  for (const t of [
    'It must be a normal processor pin, so the start-up code can read it before the main firmware runs.',
    'The pin must be a normal processor pin.', 'The reset pin must be a regular pin.',
  ]) assert.equal(hit(t), null, t);
  for (const t of [
    'It must be a race.', 'It must be a stale cache, so the page can fail.', 'It must be a normal timeout, so the page can load again.', 'It must be a normal processor pin.', 'The unlabelled one must be a normal processor pin.',
    'The pin must be a normal processor pin, because it reads high.', 'The pin must be a broken pin.', 'The pin must be the reset pin.', 'The pin must be a normal pin that broke.', 'It must be a normal pin fault, so the board can fail.',
    'It must be a normal processor pin, so it reads high.', 'It should be a normal processor pin.',
  ]) assert.notEqual(hit(t), null, t);
});

test('a guess whose sentence ends with "it isn\'t proven" is labelled', () => {
  for (const t of [
    'That probably killed the simulator, but it isn\'t proven.', 'That probably killed the simulator, but it isn\u2019t proven.', 'It was probably the load, but that wasn\'t checked.', 'It is likely the cache, though this isn\'t yet confirmed.',
  ]) assert.equal(hit(t), null, t);
  for (const t of [
    'It is probably the cache, but the ticket isn\'t confirmed.', 'It is probably the cache, but it isn\'t proven wrong yet.', 'It is probably the cache, and it isn\'t new.', 'It is probably the cache. It isn\'t proven.', 'It isn\'t proven, but it is probably the cache.',
  ]) assert.notEqual(hit(t), null, t);
});

test('a ranking an agent made is relayed, not guessed', () => {
  for (const t of ['The worker named the lines most likely to fail.', 'The reviewer listed the three cases most likely to break.']) assert.equal(hit(t), null, t);
  for (const t of ['The lines most likely to fail are in the parser.', 'The worker named the cause, most likely the cache.', 'The worker named the line, which is likely to fail.', 'I named the lines most likely to fail.', 'The worker named the lines most likely broken.',
    'The worker is most likely to fail.']) assert.notEqual(hit(t), null, t);
});

test('a label the reply puts on its own hedge in other words is a label (T-1209)', () => {
  for (const t of [
    '**Likely cause, not proven:** the loader never times out.', '**Likely cause, not tested on its own yet:** one line clears the badge.',
    'That is probably why it stopped, but it isn\'t proven, so it runs again.', 'That\'s probably your machine; the trace holds no label, so it isn\'t proven.',
    'The oven is probably still warm, but I haven\'t confirmed that. More after lunch.', 'Probably our own loader dropping the link (inferred) |',
    'That the queue will stall tonight is my guess, not something I have seen.',
  ]) assert.equal(hit(t), null, t);
  for (const t of [
    'It is probably the cache. So it isn\'t proven.', 'It is probably the cache, so it isn\'t new.', 'It is probably the cache, so the ticket isn\'t confirmed.', 'It is probably the cache, so it isn\'t proven wrong yet.',
    'The port is fixed (inferred). It is probably the cache.', 'It is probably the cache, but I haven\'t confirmed the ticket.', 'It is my guess, not something new: the cache.', 'Likely cause: the cache, not proven otherwise.',
  ]) assert.notEqual(hit(t), null, t);
});
