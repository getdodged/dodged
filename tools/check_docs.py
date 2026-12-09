"""Documents of the store: UTF-8 without damage, one title, closed fences, local links that lead somewhere.

    python -I tools/check_docs.py
"""
from pathlib import Path
from urllib.parse import unquote
import json
import re

root = Path(__file__).resolve().parents[1]
files = [root.parent / 'AGENTS.md', root / 'AGENTS.md', root / 'README.md']
files += sorted((root / 'docs').rglob('*.md'))
files += [root / 'launcher/README.md', root / 'contracts/README.md', root / 'spec/README.md']
files += sorted((root / 'launcher/crates').glob('*/README.md'))
files += [root / 'site/README.md']
files += sorted((root / 'games').glob('*/README.md'))
files.append(root / 'Децентрализованный магазин игр — iroh.md')
# History is a record of its day and is not rewritten: files it links to may have been moved or
# removed since. Its broken links are counted, not refused.
HISTORY = (root / 'docs/reviews', root / 'docs/history.md', root / 'docs/agents-journal-2026-11.md')
links = 0
stale = 0
for file in files:
    history = any(old == file or old in file.parents for old in HISTORY)
    body = file.read_text(encoding='utf-8-sig')
    assert '�' not in body, file
    assert not re.search(r'[\x00-\x08\x0b\x0c\x0e-\x1f]', body), (file, 'control character (e.g. a "\\f" that ate an f)')
    assert not re.search(r'\?{4,}', body), (file, 'Possible lossy console encoding')
    assert body.count('```') % 2 == 0, file
    prose = re.sub(r'```[^\n]*\n.*?```', '', body, flags=re.S)
    assert len(re.findall(r'^# ', prose, re.M)) == 1, file
    headings = re.findall(r'^#{1,4} .+$', prose, re.M)
    assert history or len(headings) == len(set(headings)), file
    if not history and file.name != 'eth-store-spec.md':
        assert 'GPWHO2' not in body, (file, 'retired GPWHO2 in live document')
    for link in re.findall(r'\]\(([^)]+)\)', body):
        if link.startswith(('https://', 'http://', '#')):
            continue
        path = unquote(link.split('#', 1)[0])
        if (file.parent / path).exists():
            links += 1
        elif '.archive/' in path:
            stale += 1
        else:
            assert history, (file.name, path)
            stale += 1

# The site names only addresses the mainnet description of the family names, links them to the
# mainnet explorer, and only in the raw form 0:<hex> — a friendly EQ…/kQ… form would pass unchecked.
ADDRESS = r'(?i)\b0:[0-9a-f]{64}\b'
family = (root / 'spec/families/dodged-open-1/mainnet.json').read_text(encoding='utf-8')
known = {a.lower() for a in re.findall(ADDRESS, family)}
page = (root / 'site/index.php').read_text(encoding='utf-8')
site = sorted({a.lower() for a in re.findall(ADDRESS, page)})
assert set(site) <= known, ('site/index.php: addresses not in mainnet.json', sorted(set(site) - known))
assert 'testnet.tonviewer.com' not in page, 'site/index.php: links to the testnet explorer'
friendly = re.findall(r'(?<![A-Za-z0-9_-])[EUk0]Q[A-Za-z0-9_-]{46}(?![A-Za-z0-9_-])', page)
assert not friendly, ('site/index.php: write addresses as 0:<hex>', friendly)

def read(path):
    return (root / path).read_text(encoding='utf-8-sig')


# A document of docs/ outside the map of README.md either starts a line of its first lines with
# the mark `> **История.**` or is named here: an agent who finds it by grep must not take a
# retired rule for a live one.
UNMAPPED_LIVE = {'design-inventory.md'}
mapped = {Path(unquote(link.split('#', 1)[0])).name
          for link in re.findall(r'\]\(([^)]+)\)', read('README.md') + read('AGENTS.md'))}
for doc in sorted((root / 'docs').glob('*.md')):
    head = doc.read_text(encoding='utf-8-sig').splitlines()[:8]
    marked = any(line.startswith('> **История.**') for line in head)
    assert doc.name in mapped or doc.name in UNMAPPED_LIVE or marked, (doc.name, 'map it or mark it as history')
    assert not (marked and doc.name in UNMAPPED_LIVE), (doc.name, 'history is not live')

# Command names follow the rule of docs/launcher-commands.md: a listed family, `set_<setting>`,
# or a command named there as one without a family.
rule = re.search(r'Семейства: (.+)', read('docs/launcher-commands.md')).group(1)
families = set(re.findall(r'`(\w+)`', rule.split('Без семейства')[0]))
single = set(re.findall(r'`(\w+)`', rule.split('Без семейства')[1].split('.')[0]))
build = read('launcher/src-tauri/build.rs')
commands = re.findall(r'"(\w+)"', build[build.index('commands(&['):].split(']', 1)[0])
odd = [c for c in commands if c not in single and not c.startswith('set_') and c.split('_')[0] not in families]
assert not odd, ('docs/launcher-commands.md: command outside the named families', odd)
unused = families - {c.split('_')[0] for c in commands}
assert not unused, ('docs/launcher-commands.md: family without commands', sorted(unused))

# Who sees the IP (policy §10) names the rate sources the launcher asks by itself, with their count.
sources = len(re.findall(r'^\s*Source \{', read('launcher/src-tauri/src/rate.rs'), re.M))
privacy = read('docs/reference-launcher-policy.md').split('## 10.', 1)[1].split('\n## ', 1)[0]
assert f'| Источники курса ({sources} бирж' in privacy, ('policy §10: rate sources row', sources)
# ...and every server the TON reads call by address (ton.org for the config, TON Center for sending).
for host in re.findall(r'"https://(?:testnet\.)?([\w.-]+)/', read('launcher/src-tauri/src/ton_reads.rs')):
    assert host in privacy, ('policy §10: who sees the IP', host)

# One file of rights per command: a file of a removed command (Tauri never deletes it) is stale.
generated = {p.stem for p in (root / 'launcher/src-tauri/permissions/autogenerated').glob('*.toml')}
assert generated == set(commands), ('permissions/autogenerated: one file per command of build.rs',
                                    sorted(generated ^ set(commands)))

# The kind of a command is its column «Вид»; a `*_status` is a read.
def cells(row):
    """Cells of a Markdown table row: `|` inside `code` or written `\\|` does not split."""
    masked = re.sub(r'`[^`]*`', lambda m: '_' * len(m.group(0)), row.replace('\\|', '__'))
    bars = [i for i, c in enumerate(masked) if c == '|']
    return [row[a + 1:b].strip() for a, b in zip(bars, bars[1:])]


for row in read('docs/launcher-commands.md').splitlines():
    if row.startswith('| `') and len(cells(row)) == 4:
        name, _, kind, _ = cells(row)
        assert kind in ('чтение', 'действие'), ('docs/launcher-commands.md: kind', name, kind)
        assert not name.endswith('_status`') or kind == 'чтение', ('docs/launcher-commands.md: status is a read', name)

# Reviewers build another's version under another Windows account or on another PC: a separate
# `--toolchain` alone does not protect, and no tool builds in a sandbox (decision 16.11 on M-01).
assert 'собирают в песочнице' not in read('docs/reference-launcher-policy.md'), 'policy §9: reviewers build under another Windows account or PC'
live =[f for f in files if not any(old == f or old in f.parents for old in HISTORY)]
for file in live:
    text = file.read_text(encoding='utf-8-sig')
    advice = [line[:80] for line in text.splitlines()
              if 'rebuild_launcher' in line and '`--toolchain`' in line and 'не защищает' not in line]
    assert not advice, (file.name, 'a separate --toolchain does not protect: another Windows account or PC', advice)
    # Edition 15 replaced the fixed 30 % VIP split with VipPass (≥ 15 % floor, launcher VIP_SPLIT 50/40/10).
    assert not re.search(r'30 % оплат\w* VIP и цены мест доски', text), (file.name, 'treasury share: write «всю цену места на доске»')

# A row of the journal of decisions has four cells — date, decision, status, document — and a test its
# status names exists in the code.
code = '\n'.join(f.read_text(encoding='utf-8', errors='ignore')
                 for base in ('launcher/src-tauri/src', 'launcher/crates', 'launcher/vendor', 'launcher/tests',
                              'contracts/tests', 'tools')
                 for f in (root / base).rglob('*')
                 if f.suffix in ('.rs', '.ts', '.mjs', '.py') and not {'target', 'node_modules'} & set(f.parts))
for n, row in enumerate(read('docs/decisions.md').split('\n'), 1):
    if not row.startswith('| ') or row.startswith(('| Дата', '| ---')):
        continue
    assert len(cells(row)) == 4, ('docs/decisions.md', n, 'four cells, a `|` in text as `\\|`', len(cells(row)))
    for names in re.findall(r'тест\w*((?:\s*(?:,|и)?\s*`[a-z0-9_]+`)+)', cells(row)[2]):
        for name in re.findall(r'`([a-z0-9]+(?:_[a-z0-9]+)+)`', names):
            assert name in code, ('docs/decisions.md', n, 'no such test', name)

# The site's fallback build is the newest delivery dist-<version>/build.json.
deliveries = sorted(root.glob('dist-*/build.json'), key=lambda p: [int(x) for x in re.findall(r'\d+', p.parent.name)])
if deliveries:
    build_json = json.loads(deliveries[-1].read_text(encoding='utf-8'))
    php = read('site/site.php')
    for value in (build_json['version'], build_json['executable']['bytes'], build_json['executable']['blake3']):
        assert str(value) in php, ('site/site.php: fallback differs from', deliveries[-1].parent.name, value)

# Fixture numbers live in one table of testnet-state.md; its rows name the records of the testnet
# support file (the product's config/support.json is mainnet).
support = json.loads(read('launcher/src-tauri/config/support-testnet.json'))
fixtures = {row.split('|')[3].strip(' `'): row for row in read('docs/testnet-state.md').splitlines()
            if re.match(r'\| \d+ \|', row)}
assert '`ownRecord`' in fixtures[support['ownRecord']], 'testnet-state: ownRecord row'
policy = read('docs/reference-launcher-policy.md')
assert not re.search(r'testnet[^|.;]{0,30}запись №\d', policy), 'policy: name the fixture, its number is in testnet-state'
# Elsewhere a fixture is named by its role, without its number (decision 16.11).
for path in ('docs/reference-launcher-policy.md', 'docs/release-readiness.md'):
    numbered = re.findall(r'(?:фикстур|testnet|куратор|лаунчер|запис)\w*\W{1,3}№\s?\d+', read(path))
    assert not numbered, (path, 'a fixture number outside the table of testnet-state', numbered)

print(json.dumps({'documents_checked': len(files), 'local_links_checked': links,
                  'stale_links_in_history': stale, 'site_addresses': len(site),
                  'utf8_headings_fences': 'OK'}, indent=2))
