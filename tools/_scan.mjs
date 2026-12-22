import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';

const root = process.argv[2] ?? process.cwd();
const needle = process.argv[3] ?? 'Binding::new';
const files = [];
function walk(dir) {
  for (const name of readdirSync(dir)) {
    if (name === 'target' || name === '.git' || name === 'node_modules') continue;
    const p = join(dir, name);
    const s = statSync(p);
    if (s.isDirectory()) walk(p);
    else if (/\.(rs|toml|md)$/.test(name)) files.push(p);
  }
}
walk(root);
for (const file of files) {
  const lines = readFileSync(file, 'utf8').split(/\r?\n/);
  lines.forEach((line, i) => {
    if (line.includes(needle)) console.log(`${relative(root, file)}:${i + 1}: ${line.trim()}`);
  });
}
