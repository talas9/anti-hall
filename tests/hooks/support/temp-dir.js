'use strict';

// Scratch folders for Node tests, removed when the test process exits (pass or fail; `node --test` runs each file in its
// own process). Only the exact paths created here are removed, and rmSync unlinks a symlink instead of following it.
// AH_PARITY_KEEP=1 keeps them for a post-mortem, as in ah-engine/tests/common/testtmp.rs.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const made = [];

process.on('exit', () => {
  if (process.env.AH_PARITY_KEEP) return;
  for (const dir of made) {
    try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* one stuck folder must not keep the others */ }
  }
});

function tempDir(prefix) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  made.push(dir);
  return dir;
}

module.exports = { tempDir };
