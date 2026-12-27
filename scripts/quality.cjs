const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const root = path.resolve(__dirname, '..');

function run(command, args, capture = false) {
    const result = spawnSync(command, args, {
        cwd: root,
        encoding: 'utf8',
        stdio: capture ? ['ignore', 'pipe', 'pipe'] : 'inherit',
        maxBuffer: 16 * 1024 * 1024
    });
    if (result.error) throw new Error(`${command}: ${result.error.message}`);
    if (result.status !== 0) {
        throw new Error(`${command} failed (${result.status ?? result.signal})${capture ? `\n${result.stderr}\n${result.stdout}` : ''}`);
    }
    return result.stdout;
}

const PARTS = {
    scripts(files) {
        const scripts = files.filter(file => /^scripts\/.*\.(cjs|js)$/.test(file));
        console.log(`Checking JavaScript syntax in ${scripts.length} files.`);
        for (const file of scripts) run(process.execPath, ['--check', file]);
        const tests = scripts.filter(file => /\.test\.(cjs|js)$/.test(file));
        if (tests.length === 0) throw new Error('No JavaScript tests found.');
        run(process.execPath, ['--test', ...tests]);
    },
    server() {
        // Without FFmpeg the tests that make real files would be skipped silently.
        run('ffmpeg', ['-version'], true);
        run('cargo', ['fmt', '--all', '--check']);
        run('cargo', ['clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings']);
        run('cargo', ['test', '--locked', '--workspace']);
    },
    fetcher(files, base) {
        run('dotnet', ['restore', 'cruncharr.sln']);
        const changed = new Set(run('git', ['diff', '--name-only', '--diff-filter=ACMR', '-z', base, '--', '*.cs'], true).split('\0'));
        const known = new Set(run('git', ['ls-files', '-z'], true).split('\0'));
        const csharp = files.filter(file => file.endsWith('.cs') && (changed.has(file) || !known.has(file)));
        if (csharp.length) {
            run('dotnet', ['format', 'whitespace', 'cruncharr.sln', '--no-restore', '--verify-no-changes', '--include', ...csharp]);
        }
        run('dotnet', ['build', 'cruncharr.sln', '--configuration', 'Release', '--no-restore', '-p:RunAnalyzersDuringBuild=true']);
        run('dotnet', ['test', 'src/Cruncharr.Core.Tests/Cruncharr.Core.Tests.csproj', '--configuration', 'Release', '--no-build', '--no-restore']);
    }
};

function options(args) {
    const usage = `Usage: node scripts/quality.cjs [--base <base-commit>] [--part ${Object.keys(PARTS).join('|')}]`;
    const chosen = { base: 'HEAD', part: null };
    for (let index = 0; index < args.length; index += 2) {
        const [name, value] = [args[index]?.slice(2), args[index + 1]];
        if (!['--base', '--part'].includes(args[index]) || !value || value.startsWith('-')) throw new Error(usage);
        chosen[name] = value;
    }
    if (chosen.part && !Object.hasOwn(PARTS, chosen.part)) throw new Error(usage);
    return chosen;
}

function main() {
    const { base: name, part } = options(process.argv.slice(2));
    if (Number(process.versions.node.split('.')[0]) < 22) throw new Error('Node.js 22 or newer is required.');
    const base = run('git', ['rev-parse', '--verify', `${name}^{commit}`], true).trim();
    run('git', ['diff', '--check', base]);
    const files = [...new Set(run('git', ['ls-files', '--cached', '--others', '--exclude-standard', '-z'], true).split('\0'))]
        .filter(file => file && fs.existsSync(path.join(root, file)));
    for (const check of part ? [part] : Object.keys(PARTS)) PARTS[check](files, base);
    console.log('Quality checks passed. Live integrations and rendered UI require separate checks when affected.');
}

try {
    main();
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
