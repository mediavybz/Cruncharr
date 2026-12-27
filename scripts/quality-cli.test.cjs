const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

test('the quality command rejects unsupported options', () => {
    for (const args of [['--skip-tests'], ['--base'], ['--part', 'nothing'], ['--part', 'toString']]) {
        const result = spawnSync(process.execPath, [path.join(__dirname, 'quality.cjs'), ...args], { encoding: 'utf8' });
        assert.equal(result.status, 1, args.join(' '));
        assert.match(result.stderr, /Usage:/);
    }
});
