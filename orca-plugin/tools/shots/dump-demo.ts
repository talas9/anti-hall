// Writes the sample snapshots the screenshot harness feeds the panel: `node tools/shots/dump-demo.ts`.
import { writeFileSync } from 'node:fs'
import { demoSnapshot, busySnapshot } from '../../src/worker/demo.ts'

const write = (name: string, data: unknown) => writeFileSync(new URL(`./${name}`, import.meta.url), JSON.stringify(data, null, 2) + '\n')
write('demo.json', demoSnapshot(Date.now()))
write('harbor.json', busySnapshot(Date.now()))
