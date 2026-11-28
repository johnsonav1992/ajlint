#!/usr/bin/env node
const { spawnSync } = require('node:child_process');
const { existsSync } = require('node:fs');
const path = require('node:path');

const exe = process.platform === 'win32' ? 'ajlint.exe' : 'ajlint';
const bin = path.join(__dirname, `${process.platform}-${process.arch}`, exe);

if (!existsSync(bin)) {
  console.error(`ajlint: no binary for ${process.platform}-${process.arch}`);
  process.exit(2);
}

const result = spawnSync(bin, process.argv.slice(2), { stdio: 'inherit' });

process.exit(result.status ?? 1);
