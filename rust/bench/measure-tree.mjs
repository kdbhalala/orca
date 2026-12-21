#!/usr/bin/env node
// Process-tree RAM/CPU benchmark. macOS (ps + footprint) and Linux (/proc). No npm deps.
// Usage: see rust/bench/README.md

import { spawn, execFile } from 'node:child_process';
import {
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
  existsSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const MIB = 1024 * 1024;
const SCHEMA = 'orca-rust-bench/1';
const USAGE = `Usage:
  node rust/bench/measure-tree.mjs run --variant <label>=<command> [--variant ...] [options]
  node rust/bench/measure-tree.mjs attach --pid <pid> [options]
  node rust/bench/measure-tree.mjs startup --variant <label>=<command> [--variant ...]
      (--ready-socket <path> | --ready-line <regex>) [options]

Options (defaults):
  --runs 10  --duration 120  --warmup 10  --interval 1  --cooldown 2
  --timeout-ms 10000  --out ./bench-results
Variants run interleaved: run 1 is A,B; run 2 is B,A; and so on.`;

const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));
const round = (value, digits = 3) => Number(value.toFixed(digits));

export function parseCpuTime(text) {
  let days = 0;
  let rest = text;
  const dash = rest.indexOf('-');
  if (dash >= 0) {
    days = Number(rest.slice(0, dash));
    rest = rest.slice(dash + 1);
  }
  const seconds = rest.split(':').reduce((acc, part) => acc * 60 + Number(part), 0);
  const total = days * 86400 + seconds;
  if (!Number.isFinite(total)) throw new Error(`Unparsed ps cputime: ${text}`);
  return total;
}

export function median(values) {
  return percentile([...values].sort((a, b) => a - b), 0.5);
}

function percentile(sorted, q) {
  if (sorted.length === 0) throw new Error('percentile of empty list');
  const pos = (sorted.length - 1) * q;
  const low = Math.floor(pos);
  const high = Math.ceil(pos);
  return sorted[low] + (sorted[high] - sorted[low]) * (pos - low);
}

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// Percentile bootstrap of the median; fixed seed so reruns give the same CI.
export function bootstrapMedianCi(values, resamples = 10000, seed = 1) {
  if (values.length < 2) return [values[0], values[0]];
  const random = mulberry32(seed);
  const n = values.length;
  const medians = [];
  for (let i = 0; i < resamples; i++) {
    const pick = [];
    for (let j = 0; j < n; j++) pick.push(values[Math.floor(random() * n)]);
    medians.push(median(pick));
  }
  medians.sort((a, b) => a - b);
  return [percentile(medians, 0.025), percentile(medians, 0.975)];
}

export function statOf(values) {
  return {
    n: values.length,
    median: round(median(values)),
    ci95: bootstrapMedianCi(values).map((v) => round(v)),
    min: round(Math.min(...values)),
    max: round(Math.max(...values))
  };
}

export function buildTree(table, rootPid) {
  if (!table.has(rootPid)) return [];
  const children = new Map();
  for (const [pid, info] of table) {
    if (!children.has(info.ppid)) children.set(info.ppid, []);
    children.get(info.ppid).push(pid);
  }
  const pids = [];
  const queue = [rootPid];
  while (queue.length > 0) {
    const pid = queue.shift();
    pids.push(pid);
    queue.push(...(children.get(pid) ?? []));
  }
  return pids;
}

function readOptional(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

async function readDarwinTable() {
  const { stdout } = await execFileAsync('ps', ['-A', '-o', 'pid=,ppid=,time=,comm=']);
  const table = new Map();
  for (const line of stdout.split('\n')) {
    const match = /^\s*(\d+)\s+(\d+)\s+(\S+)\s+(.*\S)\s*$/.exec(line);
    if (!match) continue;
    table.set(Number(match[1]), {
      ppid: Number(match[2]),
      name: basename(match[4]),
      cpuSec: parseCpuTime(match[3])
    });
  }
  return table;
}

function readLinuxTable(clkTck) {
  const table = new Map();
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    const stat = readOptional(`/proc/${entry}/stat`);
    if (stat === null) continue;
    const open = stat.indexOf('(');
    const close = stat.lastIndexOf(')');
    // Fields after ")" start at field 3 (state): ppid is index 1, utime 11, stime 12.
    const fields = stat.slice(close + 2).split(' ');
    table.set(Number(entry), {
      ppid: Number(fields[1]),
      name: stat.slice(open + 1, close),
      cpuSec: (Number(fields[11]) + Number(fields[12])) / clkTck
    });
  }
  return table;
}

async function clockTicks() {
  const { stdout } = await execFileAsync('getconf', ['CLK_TCK']);
  return Number(stdout.trim());
}

function linuxMemoryBytes(pid) {
  const rollup = readOptional(`/proc/${pid}/smaps_rollup`);
  const pss = rollup && /^Pss:\s+(\d+)\s+kB/m.exec(rollup);
  if (pss) return Number(pss[1]) * 1024;
  const status = readOptional(`/proc/${pid}/status`);
  const rss = status && /^VmRSS:\s+(\d+)\s+kB/m.exec(status);
  return rss ? Number(rss[1]) * 1024 : null;
}

async function darwinFootprintBytes(pids) {
  const dir = mkdtempSync(join(tmpdir(), 'orca-bench-fp-'));
  const file = join(dir, 'footprint.json');
  try {
    // footprint skips pids that exited and still exits 0.
    await execFileAsync('footprint', ['--noCategories', '-j', file, ...pids.map(String)]);
    const doc = JSON.parse(readFileSync(file, 'utf8'));
    return new Map(doc.processes.map((proc) => [proc.pid, proc.footprint]));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export function createSampler(platform = process.platform) {
  if (platform === 'darwin') {
    return {
      metric: 'footprint',
      readTable: readDarwinTable,
      memoryFor: darwinFootprintBytes
    };
  }
  if (platform === 'linux') {
    let ticks = null;
    return {
      metric: 'pss',
      readTable: async () => {
        ticks ??= await clockTicks();
        return readLinuxTable(ticks);
      },
      memoryFor: async (pids) => {
        const out = new Map();
        for (const pid of pids) {
          const bytes = linuxMemoryBytes(pid);
          if (bytes !== null) out.set(pid, bytes);
        }
        return out;
      }
    };
  }
  throw new Error(`Unsupported platform: ${platform} (macOS and Linux only)`);
}

async function snapshot(sampler, rootPid) {
  const table = await sampler.readTable();
  const pids = buildTree(table, rootPid);
  if (pids.length === 0) return null;
  const memory = await sampler.memoryFor(pids);
  const procs = pids
    .filter((pid) => memory.has(pid))
    .map((pid) => ({
      pid,
      name: table.get(pid).name,
      cpuSec: table.get(pid).cpuSec,
      memBytes: memory.get(pid)
    }));
  if (procs.length === 0) return null;
  return { pids, procs };
}

export async function sampleTree(sampler, rootPid, { duration, interval }) {
  const start = performance.now();
  const samples = [];
  let lastPids = [];
  for (let tick = 0; ; tick++) {
    const wait = start + tick * interval * 1000 - performance.now();
    if (wait > 0) await sleep(wait);
    const t = (performance.now() - start) / 1000;
    const snap = await snapshot(sampler, rootPid);
    if (snap === null) break;
    lastPids = snap.pids;
    samples.push({ t: round(t), procs: snap.procs });
    if (t >= duration) break;
  }
  return { samples, lastPids };
}

function seriesByName(samples, valueOf) {
  const names = new Set(samples.flatMap((s) => s.procs.map((p) => p.name)));
  const out = new Map([...names].map((name) => [name, []]));
  for (const sample of samples) {
    const sums = new Map();
    for (const proc of sample.procs) {
      sums.set(proc.name, (sums.get(proc.name) ?? 0) + valueOf(proc));
    }
    for (const name of names) out.get(name).push(sums.get(name) ?? 0);
  }
  return out;
}

function cpuPercent(samples) {
  const byName = new Map();
  let total = 0;
  for (let i = 1; i < samples.length; i++) {
    const before = new Map(samples[i - 1].procs.map((p) => [p.pid, p]));
    for (const proc of samples[i].procs) {
      const prev = before.get(proc.pid);
      if (!prev) continue;
      const delta = proc.cpuSec - prev.cpuSec;
      byName.set(proc.name, (byName.get(proc.name) ?? 0) + delta);
      total += delta;
    }
  }
  const wall = samples[samples.length - 1].t - samples[0].t;
  if (wall <= 0) return { tree: 0, byName: new Map() };
  return {
    tree: (total / wall) * 100,
    byName: new Map([...byName].map(([name, delta]) => [name, (delta / wall) * 100]))
  };
}

export function summarizeRun(samples, warmup) {
  const window = samples.filter((s) => s.t >= warmup);
  if (window.length < 2) {
    throw new Error(`Only ${window.length} sample(s) after warmup ${warmup} s; raise --duration`);
  }
  const treeMem = window.map((s) => s.procs.reduce((acc, p) => acc + p.memBytes, 0) / MIB);
  const memByName = seriesByName(window, (p) => p.memBytes / MIB);
  const cpu = cpuPercent(window);
  const processes = {};
  for (const [name, series] of memByName) {
    processes[name] = {
      memMiB: round(median(series)),
      memPeakMiB: round(Math.max(...series)),
      cpuPct: round(cpu.byName.get(name) ?? 0)
    };
  }
  return {
    windowSec: round(window[window.length - 1].t - window[0].t),
    samples: window.length,
    tree: {
      memMiB: round(median(treeMem)),
      memPeakMiB: round(Math.max(...treeMem)),
      cpuPct: round(cpu.tree)
    },
    processes
  };
}

export function aggregateRuns(runs) {
  const names = [...new Set(runs.flatMap((r) => Object.keys(r.processes)))].sort();
  const processes = {};
  for (const name of names) {
    processes[name] = {
      memMiB: statOf(runs.map((r) => r.processes[name]?.memMiB ?? 0)),
      cpuPct: statOf(runs.map((r) => r.processes[name]?.cpuPct ?? 0))
    };
  }
  return {
    runs: runs.length,
    tree: {
      memMiB: statOf(runs.map((r) => r.tree.memMiB)),
      cpuPct: statOf(runs.map((r) => r.tree.cpuPct))
    },
    processes
  };
}

function groupAlive(pgid) {
  try {
    process.kill(-pgid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

function signalGroup(pgid, signal) {
  try {
    process.kill(-pgid, signal);
  } catch (error) {
    if (error.code !== 'ESRCH') throw error;
  }
}

async function stopGroup(pgid) {
  signalGroup(pgid, 'SIGTERM');
  for (let i = 0; i < 50 && groupAlive(pgid); i++) await sleep(100);
  if (groupAlive(pgid)) signalGroup(pgid, 'SIGKILL');
}

function launch(command) {
  const child = spawn(command, {
    shell: true,
    detached: true,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, ORCA_BACKGROUND_LAUNCH: '1' }
  });
  child.output = '';
  const keepTail = (chunk) => {
    child.output = (child.output + chunk.toString('utf8')).slice(-65536);
  };
  child.stdout.on('data', keepTail);
  child.stderr.on('data', keepTail);
  return child;
}

async function measureVariant(sampler, variant, opts) {
  const child = launch(variant.command);
  try {
    const { samples } = await sampleTree(sampler, child.pid, opts);
    return summarizeRun(samples, opts.warmup);
  } finally {
    await stopGroup(child.pid);
  }
}

async function runInterleaved(variants, opts, measureOne) {
  const results = Object.fromEntries(variants.map((v) => [v.label, []]));
  for (let run = 0; run < opts.runs; run++) {
    const order = run % 2 === 0 ? variants : [...variants].reverse();
    for (const variant of order) {
      const result = await measureOne(variant);
      results[variant.label].push(result);
      console.error(`run ${run + 1}/${opts.runs} ${variant.label} done`);
      await sleep(opts.cooldown * 1000);
    }
  }
  return results;
}

function formatMiB(value) {
  return value.toFixed(1);
}

function renderRunMarkdown(title, variants, aggregates, params) {
  const lines = [
    `# ${title}`,
    '',
    `Metric: ${params.metric}. Runs: ${params.runs}. Duration: ${params.duration} s. Warmup: ${params.warmup} s. Interval: ${params.interval} s.`,
    'Values: median of runs. CI: 95% percentile bootstrap of the median.',
    ''
  ];
  for (const variant of variants) {
    const agg = aggregates[variant.label];
    lines.push(`## ${variant.label}`, '', `Command: \`${variant.command}\``, '');
    lines.push('| Process | Memory median (MiB) | Memory 95% CI | CPU % median | CPU 95% CI |');
    lines.push('| --- | ---: | --- | ---: | --- |');
    const rows = Object.entries(agg.processes).sort(
      (a, b) => b[1].memMiB.median - a[1].memMiB.median
    );
    for (const [name, stat] of rows) {
      lines.push(rowFor(name, stat.memMiB, stat.cpuPct));
    }
    lines.push(rowFor('**Whole tree**', agg.tree.memMiB, agg.tree.cpuPct), '');
  }
  if (variants.length >= 2) {
    const [a, b] = variants.map((v) => aggregates[v.label].tree);
    lines.push(`## Comparison (whole tree): Delta = ${variants[1].label} minus ${variants[0].label}`, '');
    lines.push('| Metric | ' + variants[0].label + ' | ' + variants[1].label + ' | Delta | Delta % |');
    lines.push('| --- | ---: | ---: | ---: | ---: |');
    for (const [key, label] of [['memMiB', 'Memory (MiB)'], ['cpuPct', 'CPU %']]) {
      const va = a[key].median;
      const vb = b[key].median;
      const pct = va === 0 ? 'n/a' : `${(((vb - va) / va) * 100).toFixed(1)}%`;
      lines.push(`| ${label} | ${va.toFixed(1)} | ${vb.toFixed(1)} | ${(vb - va).toFixed(1)} | ${pct} |`);
    }
    lines.push('');
  }
  return lines.join('\n');
}

function rowFor(name, mem, cpu) {
  return `| ${name} | ${formatMiB(mem.median)} | ${formatMiB(mem.ci95[0])} to ${formatMiB(mem.ci95[1])} | ${cpu.median.toFixed(2)} | ${cpu.ci95[0].toFixed(2)} to ${cpu.ci95[1].toFixed(2)} |`;
}

function renderStartupMarkdown(variants, aggregates, params) {
  const lines = [
    '# Startup probe',
    '',
    `Ready condition: ${params.ready}. Runs: ${params.runs}. Values in ms.`,
    '',
    '| Variant | Median (ms) | 95% CI (ms) | Min | Max | n |',
    '| --- | ---: | --- | ---: | ---: | ---: |'
  ];
  for (const variant of variants) {
    const s = aggregates[variant.label];
    lines.push(
      `| ${variant.label} | ${s.median} | ${s.ci95[0]} to ${s.ci95[1]} | ${s.min} | ${s.max} | ${s.n} |`
    );
  }
  return lines.join('\n') + '\n';
}

function writeOutputs(outDir, name, json, markdown) {
  mkdirSync(outDir, { recursive: true });
  writeFileSync(join(outDir, `${name}.json`), JSON.stringify(json, null, 2) + '\n');
  writeFileSync(join(outDir, `${name}.md`), markdown);
  console.error(`wrote ${join(outDir, name)}.json and .md`);
}

function parseVariant(text) {
  const eq = text.indexOf('=');
  if (eq <= 0) throw new Error(`--variant needs <label>=<command>, got: ${text}`);
  return { label: text.slice(0, eq), command: text.slice(eq + 1) };
}

export function parseArgs(argv) {
  const [mode, ...rest] = argv;
  const opts = { mode, variants: [] };
  for (let i = 0; i < rest.length; i += 2) {
    const key = rest[i];
    const value = rest[i + 1];
    if (!key?.startsWith('--') || value === undefined) {
      throw new Error(`Bad argument near: ${key ?? '(end)'}`);
    }
    const name = key.slice(2);
    if (name === 'variant') opts.variants.push(parseVariant(value));
    else if (name === 'cmd') opts.variants.push({ label: 'default', command: value });
    else opts[name] = value;
  }
  return opts;
}

function numberOpt(opts, name, fallback) {
  if (opts[name] === undefined) return fallback;
  const value = Number(opts[name]);
  if (!Number.isFinite(value) || value < 0) throw new Error(`--${name} must be a number >= 0`);
  return value;
}

function positiveOpt(opts, name, fallback) {
  const value = numberOpt(opts, name, fallback);
  if (value <= 0) throw new Error(`--${name} must be > 0`);
  return value;
}

function commonOptions(opts) {
  return {
    runs: numberOpt(opts, 'runs', 10),
    duration: numberOpt(opts, 'duration', 120),
    warmup: numberOpt(opts, 'warmup', 10),
    interval: positiveOpt(opts, 'interval', 1),
    cooldown: numberOpt(opts, 'cooldown', 2),
    out: resolve(opts.out ?? './bench-results')
  };
}

async function cmdRun(opts, sampler) {
  if (opts.variants.length === 0) throw new Error('run needs at least one --variant or --cmd');
  const common = commonOptions(opts);
  const results = await runInterleaved(opts.variants, common, (v) =>
    measureVariant(sampler, v, common)
  );
  const aggregates = Object.fromEntries(
    opts.variants.map((v) => [v.label, aggregateRuns(results[v.label])])
  );
  const json = {
    schema: SCHEMA,
    mode: 'run',
    platform: process.platform,
    metric: sampler.metric,
    params: common,
    variants: opts.variants,
    aggregate: aggregates,
    runs: results
  };
  const markdown = renderRunMarkdown('Process-tree benchmark', opts.variants, aggregates, {
    ...common,
    metric: sampler.metric
  });
  writeOutputs(common.out, 'results', json, markdown);
}

async function cmdAttach(opts, sampler) {
  if (!opts.pid) throw new Error('attach needs --pid <pid>');
  const pid = Number(opts.pid);
  if (!Number.isInteger(pid) || pid <= 0) throw new Error('--pid must be a positive integer');
  const common = commonOptions(opts);
  const { samples } = await sampleTree(sampler, pid, common);
  const run = summarizeRun(samples, common.warmup);
  const variant = { label: `pid-${pid}`, command: `(attached to pid ${pid})` };
  const aggregate = aggregateRuns([run]);
  const json = {
    schema: SCHEMA,
    mode: 'attach',
    platform: process.platform,
    metric: sampler.metric,
    params: { ...common, pid },
    aggregate: { [variant.label]: aggregate },
    runs: { [variant.label]: [run] },
    samples
  };
  const markdown = renderRunMarkdown('Attached process tree', [variant], { [variant.label]: aggregate }, {
    ...common,
    metric: sampler.metric
  });
  writeOutputs(common.out, 'attach', json, markdown);
}

function readyCheck(opts) {
  if (opts['ready-socket']) {
    const path = resolve(opts['ready-socket']);
    return {
      describe: `socket ${path}`,
      prepare: () => {
        if (!existsSync(path)) return;
        if (!lstatSync(path).isSocket()) {
          throw new Error(`${path} exists and is not a socket; remove it first`);
        }
        unlinkSync(path);
      },
      ready: (child) => existsSync(path) && lstatSync(path).isSocket() && child.exitCode === null
    };
  }
  if (opts['ready-line']) {
    const pattern = new RegExp(opts['ready-line'], 'm');
    return {
      describe: `stdout matches /${opts['ready-line']}/`,
      prepare: () => {},
      ready: (child) => pattern.test(child.output)
    };
  }
  throw new Error('startup needs --ready-socket <path> or --ready-line <regex>');
}

async function timeToReady(variant, check, timeoutMs) {
  check.prepare();
  const child = launch(variant.command);
  const start = performance.now();
  try {
    for (;;) {
      if (check.ready(child)) return performance.now() - start;
      if (child.exitCode !== null) throw new Error(`${variant.label} exited before ready`);
      if (performance.now() - start > timeoutMs) {
        throw new Error(`${variant.label} not ready after ${timeoutMs} ms`);
      }
      await sleep(5);
    }
  } finally {
    await stopGroup(child.pid);
  }
}

async function cmdStartup(opts) {
  if (opts.variants.length === 0) throw new Error('startup needs at least one --variant or --cmd');
  const common = commonOptions(opts);
  const timeoutMs = numberOpt(opts, 'timeout-ms', 10000);
  const check = readyCheck(opts);
  const results = await runInterleaved(opts.variants, common, (v) =>
    timeToReady(v, check, timeoutMs)
  );
  const aggregates = Object.fromEntries(
    opts.variants.map((v) => [v.label, statOf(results[v.label])])
  );
  const json = {
    schema: SCHEMA,
    mode: 'startup',
    platform: process.platform,
    params: { ...common, timeoutMs, ready: check.describe },
    variants: opts.variants,
    aggregate: aggregates,
    runsMs: results
  };
  writeOutputs(
    common.out,
    'startup',
    json,
    renderStartupMarkdown(opts.variants, aggregates, { runs: common.runs, ready: check.describe })
  );
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (!['run', 'attach', 'startup'].includes(opts.mode)) {
    console.error(USAGE);
    process.exitCode = 2;
    return;
  }
  if (opts.mode === 'startup') return cmdStartup(opts);
  const sampler = createSampler();
  if (opts.mode === 'attach') return cmdAttach(opts, sampler);
  return cmdRun(opts, sampler);
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1] ?? '')).href) {
  main().catch((error) => {
    console.error(`measure-tree: ${error.message}`);
    process.exitCode = 1;
  });
}
