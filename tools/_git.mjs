import { execFileSync } from 'node:child_process';
const [root, ...args] = process.argv.slice(2);
const out = execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
process.stdout.write(out);
