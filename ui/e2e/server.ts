// Starts the UI's dev server with the mock backend on a free port, for the whole run.
import { mkdtempSync, rmSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'vite';
import type { TestProject } from 'vitest/node';

declare module 'vitest' {
  export interface ProvidedContext {
    app: string;
  }
}

export default async function setup(project: TestProject) {
  const outside = Object.keys(networkInterfaces()).filter((n) => n !== 'lo');
  if (outside.length) throw new Error(`Run this with "pnpm e2e": the browser must have no network but loopback, and there is ${outside.join(', ')}.`);
  Object.assign(process.env, { VITE_MOCK: '1', MOCK_FLOWS: '5', MOCK_INTERVAL: '99999999' });
  const root = new URL('..', import.meta.url).pathname;
  const cacheDir = mkdtempSync(join(tmpdir(), 'hermaion-e2e-'));
  // No reload in the middle of a test when a source file is saved.
  const vite = await createServer({ configFile: join(root, 'vite.config.ts'), root, cacheDir, logLevel: 'warn', server: { port: 0, hmr: false, watch: null } });
  await vite.listen();
  project.provide('app', `http://127.0.0.1:${(vite.httpServer!.address() as AddressInfo).port}`);
  return async () => {
    await vite.close();
    rmSync(cacheDir, { recursive: true, force: true });
  };
}
