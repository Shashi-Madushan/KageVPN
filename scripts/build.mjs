#!/usr/bin/env node
// Unsigned local builds through `tauri build`. Tauri merges src-tauri/tauri.<platform>.conf.json on
// its own, so each OS needs no extra flags. Signed, updater-ready builds are `npm run release`.
//
//   npm run build:mac       macOS .app + .dmg      (run on a Mac)
//   npm run build:windows   Windows NSIS installer (run on Windows)
//   npm run build:all       whatever this machine can build
//
// Tauri cannot bundle a macOS app on Windows or an NSIS installer on macOS, so `all` builds this
// machine's target and says which one needs the other OS (CI builds both).

import { spawnSync } from 'node:child_process';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const TARGETS = {
	mac: { os: 'darwin', bundles: 'app,dmg' },
	windows: { os: 'win32', bundles: 'nsis' }
};

const arg = process.argv[2];
if (arg !== 'all' && !TARGETS[arg]) {
	console.error('usage: node scripts/build.mjs <mac|windows|all>');
	process.exit(2);
}

const build = ({ bundles }) =>
	spawnSync('npx', ['tauri', 'build', '--bundles', bundles, '--config', 'src-tauri/tauri.unsigned.conf.json'], {
		cwd: root,
		stdio: 'inherit',
		shell: process.platform === 'win32'
	}).status === 0;

const wanted = arg === 'all' ? Object.keys(TARGETS) : [arg];
let failed = false;
for (const name of wanted) {
	const target = TARGETS[name];
	if (target.os !== process.platform) {
		const message = `${name}: needs ${target.os === 'darwin' ? 'macOS' : 'Windows'}, this machine is ${process.platform}`;
		if (arg === 'all') console.warn(`skipped ${message}`);
		else {
			console.error(message);
			failed = true;
		}
		continue;
	}
	if (!build(target)) failed = true;
}
process.exit(failed ? 1 : 0);
