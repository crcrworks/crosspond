import { mkdirSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

export function listDir(dir, prefix = '') {
  const out = [];
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    out.push({ name: prefix + entry.name, path: full, isDir: entry.isDirectory(), size: entry.isFile() ? statSync(full).size : 0 });
    if (entry.isDirectory()) out.push(...listDir(full, prefix + entry.name + '/'));
  }
  return out;
}

export function readText(file) {
  try {
    return readFileSync(file, 'utf8');
  } catch {
    return '';
  }
}

export function ensureDir(dir) {
  mkdirSync(dir, { recursive: true });
  return dir;
}
