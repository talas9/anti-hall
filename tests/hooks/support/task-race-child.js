'use strict';
// One side of task-store-race.test.js: `<scratch top> <folder> <number>` creates task <number>. It waits at its first lock until both
// sides are there, so both have chosen a store before either has written one.
const fs = require('node:fs');
const path = require('node:path');
const { scratch, pause } = require('./task-host.js');

const [top, cwd, n] = process.argv.slice(2);
let met = false;
const meet = () => {
  if (met) return;
  met = true;
  fs.writeFileSync(path.join(top, 'ready-' + n), '');
  const until = Date.now() + 10000;
  while (!['1', '2'].every((k) => fs.existsSync(path.join(top, 'ready-' + k)))) {
    if (Date.now() > until) throw new Error('the other side never arrived');
    pause(2);
  }
};
const s = scratch(null, { top, firstId: Number(n), lock: { before: meet } });
const made = s.create(cwd, 'T-' + n + ' [P1] task ' + n);
if (made.id === null) throw new Error('refused: ' + made.out);
