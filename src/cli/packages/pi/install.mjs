// Run in a private temporary directory. Only the trusted build tools are loaded
// by Node. The source package and its dependencies are inputs to a separate build.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { basename, delimiter, dirname, extname, isAbsolute, join, relative, resolve, sep } from 'node:path';

const stage = process.cwd();
const modules = join(stage, 'node_modules');
const deps = join(stage, 'deps');
const scripts = /\.[cm]?[jt]s$/;
const npmName = /^(?:@[a-z0-9][\w.-]*\/)?[a-z0-9][\w.-]*$/;
const piPeer = /^@(?:earendil-works|mariozechner)\/pi-(?:coding-agent|ai|agent-core|tui|schema)$/;
const manifests = [];
const string = JSON.stringify;
function check(ok, reason) {
  if (!ok) throw Error(reason);
}
function inside(root, file) {
  const rel = relative(root, file);
  return !isAbsolute(rel) && rel !== '..' && !rel.startsWith('..' + sep);
}
function npm(prefix, packages) {
  if (!packages.length) return;
  mkdirSync(prefix, { recursive: true });
  writeFileSync(join(prefix, 'package.json'), '{"private":true}');
  const cli = process.env.PATH.split(delimiter)
    .flatMap((dir) => [join(dir, 'node_modules/npm/bin/npm-cli.js'), join(dir, 'npm')])
    .find((file) => existsSync(file) && basename(realpathSync(file)) === 'npm-cli.js');
  check(cli, 'Install npm alongside Node.js and put it on PATH');
  execFileSync(
    process.execPath,
    [
      realpathSync(cli),
      'install',
      '--prefix',
      prefix,
      '--ignore-scripts',
      '--legacy-peer-deps',
      '--no-save',
      '--no-package-lock',
      '--no-audit',
      '--no-fund',
      '--fetch-retries=1',
      '--loglevel=error',
      '--',
      ...packages,
    ],
    { cwd: prefix, timeout: 90000, killSignal: 'SIGKILL', stdio: ['ignore', 'ignore', 'inherit'] },
  );
}
function manifest(root) {
  const file = join(root, 'package.json');
  if (!existsSync(file)) return {};
  check(inside(root, realpathSync(file)) && statSync(file).size <= 1048576, 'Unsafe pi manifest');
  const pkg = JSON.parse(readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  manifests.push(pkg);
  return pkg;
}
function discover(root, pkg, scan = true) {
  function entry(path) {
    const file = realpathSync(path);
    check(inside(root, file), 'pi entry leaves the selected directory');
    if (statSync(file).isDirectory()) {
      check(file !== root, 'Recursive pi entry');
      return discover(file, manifest(file), false);
    }
    check(scripts.test(file), 'Expected a JavaScript or TypeScript pi entry');
    return [file];
  }
  const declared = pkg.pi?.extensions;
  if (declared !== undefined) {
    check(
      Array.isArray(declared) && declared.every((x) => typeof x === 'string'),
      'Expected pi.extensions to be a string array',
    );
    return declared.flatMap((x) => entry(resolve(root, x)));
  }
  for (const name of ['index.ts', 'index.js', 'index.mjs', 'index.cjs']) {
    if (existsSync(join(root, name))) return entry(join(root, name));
  }
  if (!scan) return [];
  const dir = existsSync(join(root, 'extensions')) ? realpathSync(join(root, 'extensions')) : root;
  check(inside(root, dir), 'Unsafe extensions directory');
  return readdirSync(dir, { withFileTypes: true })
    .sort((a, b) => a.name.localeCompare(b.name))
    .filter(
      (x) => !x.name.startsWith('.') && x.name !== 'node_modules' && (x.isDirectory() || scripts.test(x.name)),
    )
    .flatMap((x) => entry(join(dir, x.name)));
}

function source(input) {
  const remote = input.startsWith('npm:');
  if (remote) {
    const spec = input.slice(4);
    const split = spec.lastIndexOf('@');
    const name = split > 0 ? spec.slice(0, split) : spec;
    check(
      npmName.test(name) && (split <= 0 || /^[\w.^~*-]+$/.test(spec.slice(split + 1))),
      'Use npm:name[@version]',
    );
    npm(deps, [spec]);
    input = join(deps, 'node_modules', name);
  }
  const file = realpathSync(input);
  const single = statSync(file).isFile();
  const root = single ? dirname(file) : file;
  const pkg = single ? {} : manifest(root);
  if (remote)
    check(
      pkg.pi?.extensions || existsSync(join(root, 'extensions')),
      'Expected an npm pi package with extensions',
    );
  const entries = [...new Set(single ? [file] : discover(root, pkg))];
  check(
    entries.length && entries.length <= 64 && entries.every((x) => scripts.test(x)),
    'Expected 1 to 64 pi scripts',
  );
  const name = single ? basename(file, extname(file)) : pkg.name || basename(root);
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
  check(slug, 'No usable pi package name');
  const full = slug.startsWith('pi-') ? slug : `pi-${slug}`;
  const id = full.length <= 32 ? full : full.slice(0, 23) + '-' + hash(name).slice(0, 8);
  if (!remote) {
    const dependencies = new Map();
    for (const { dependencies: required } of manifests)
      for (const [key, version] of Object.entries(required ?? {})) {
        if (piPeer.test(key) || ['typebox', '@sinclair/typebox'].includes(key)) continue;
        check(
          npmName.test(key) && typeof version === 'string' && /^[\w .^~*|<>=+-]+$/.test(version),
          'Only npm registry dependencies are supported',
        );
        check(
          !dependencies.has(key) || dependencies.get(key) === version,
          `Conflicting versions of ${key}. Install these extensions separately.`,
        );
        dependencies.set(key, version);
      }
    npm(
      deps,
      [...dependencies].map(([key, version]) => `${key}@${version}`),
    );
  }
  return { root, entries, name, id, version: pkg.version ?? '0.0.0' };
}

const hash = (text) => createHash('sha256').update(text).digest('hex');
// Keep all TOML keys quoted, including schema property names supplied by a guest.
function toml(value) {
  if (Array.isArray(value)) return `[${value.map(toml).join(', ')}]`;
  check(value !== null, 'TOML cannot represent null in a pi schema');
  if (typeof value === 'object')
    return `{ ${Object.entries(value)
      .map(([k, v]) => `${toml(k)} = ${toml(v)}`)
      .join(', ')} }`;
  return string(value).replaceAll('\x7f', '\\u007f');
}
function declaration(pkg, registration) {
  const { tools, commands, events } = registration;
  const lines = [
    `# pi ${hash(string(registration))}`,
    'schema_version = 1',
    `id = ${toml(pkg.id)}`,
    `name = ${toml('pi: ' + process.argv[2])}`,
    `version = ${toml(pkg.version)}`,
    'protocol = "1.0"',
    `events = ${toml(events)}`,
    '[script]',
    'runtime = "node"',
    'entry = "bridge.cjs"',
  ];
  for (const { name, description, input_schema } of tools) {
    lines.push(
      '[[tools]]',
      `name = ${toml(name)}`,
      `description = ${toml(description || name)}`,
      `input_schema = ${toml(input_schema)}`,
    );
  }
  for (const { name, description } of [
    ...commands,
    { name: 'pi-status', description: 'Show pi status and pending notifications' },
  ]) {
    lines.push('[[commands]]', `name = ${toml(name)}`, `description = ${toml(description)}`);
  }
  return lines.join('\n') + '\n';
}

function guestImports({ root, entries }) {
  return {
    name: 'pi',
    setup(build) {
      build.onResolve({ filter: /^pi:entries$/ }, () => ({ path: 'entries', namespace: 'pi' }));
      build.onResolve(
        { filter: /^(@(earendil-works|mariozechner)\/pi-(ai|coding-agent|tui)|node:util)$/ },
        (args) => ({ path: args.path, namespace: 'pi' }),
      );
      build.onLoad({ filter: /.*/, namespace: 'pi' }, ({ path }) => ({
        resolveDir: stage,
        contents:
          path === 'entries'
            ? entries.map((file, i) => `import f${i} from ${string(file)};`).join('\n') +
              `\nexport default [${entries.map((_, i) => 'f' + i)}];`
            : path === 'node:util'
              ? 'export const inspect = value => JSON.stringify(value);'
              : path.endsWith('/pi-tui')
                ? `export class Text {
          constructor(text) { this.text = text; }
          setText(text) { this.text = text; }
          render() { return this.text.split('\\n'); }
        }`
                : `export {Type} from 'typebox'; export const defineTool = t => t;
         export const StringEnum = (values, opts) => ({type:'string', enum:values, description:opts?.description});`,
      }));
      build.onLoad({ filter: /.*/, namespace: 'file' }, ({ path }) => {
        const file = realpathSync(path);
        check(
          file === join(stage, 'guest.js') || [root, modules, deps].some((dir) => inside(dir, file)),
          'Import leaves pi source directory',
        );
        check(statSync(file).isFile() && statSync(file).size <= 8 * 1024 * 1024, 'Invalid or oversized pi module');
      });
    },
  };
}
async function install() {
  const [major, minor] = process.versions.node.split('.').map(Number);
  check(major > 22 || (major === 22 && minor >= 18), 'pi imports require Node.js 22.18+');
  const pkg = source(process.argv[2]);
  npm(stage, [
    'esbuild@0.28.2',
    'typebox@1.3.27',
    'quickjs-emscripten-core@0.32.0',
    '@jitl/quickjs-singlefile-cjs-release-sync@0.32.0',
    'semver@7.8.6',
  ]);
  const { default: semver } = await import('semver');
  for (const { peerDependencies } of manifests)
    for (const [name, range] of Object.entries(peerDependencies ?? {})) {
      const version = piPeer.test(name)
        ? name.startsWith('@mariozechner/')
          ? '0.73.1'
          : '1.12.0'
        : name === 'typebox'
          ? '1.3.27'
          : null;
      if (version)
        check(
          semver.satisfies(version, range),
          `Incompatible peer ${name}: requires ${range}, bridge targets ${version}`,
        );
    }
  const { build } = await import('esbuild');
  const shared = { bundle: true, minify: true, logLevel: 'silent', target: 'es2022', tsconfigRaw: {} };
  const guest = await build({
    ...shared,
    entryPoints: ['guest.js'],
    write: false,
    platform: 'neutral',
    mainFields: ['module', 'main'],
    nodePaths: [join(deps, 'node_modules')],
    plugins: [guestImports(pkg)],
    alias: { '@sinclair/typebox': 'typebox', typebox: 'typebox' },
    format: 'iife',
  });
  const out = join(stage, 'package', 'bridge.cjs');
  await build({
    ...shared,
    entryPoints: ['host.cjs'],
    platform: 'node',
    outfile: out,
    define: { GUEST_SOURCE: string(guest.outputFiles[0].text), PACKAGE_ID: string(pkg.id) },
  });
  const registration = JSON.parse(
    execFileSync(process.execPath, [out, '--probe'], {
      timeout: 8000,
      killSignal: 'SIGKILL',
      maxBuffer: 262144,
      stdio: ['ignore', 'pipe', 'inherit'],
    }),
  );
  writeFileSync(join(stage, 'package', 'extension.toml'), declaration(pkg, registration));
  console.log(
    `pi ${pkg.id}: ${registration.tools.length} tools, ${registration.commands.length} commands, observers: ${registration.events.join(', ') || 'none'}. Status: /${pkg.id}:pi-status`,
  );
}
install().catch((error) => {
  console.error('pi import:', error.message.replace(/[\x00-\x1f\x7f]/g, ' ').slice(0, 1024));
  process.exitCode = 1;
});
