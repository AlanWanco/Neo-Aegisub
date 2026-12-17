#!/usr/bin/env python3
"""Run from a configured Meson tree with -Dtests=true on macOS or Linux.

python3 tools/test-gpui.py BUILD_DIR
Uses cargo from PATH (or RUSTUP_TOOLCHAIN). No installed app or desktop required.
The host starts this file as its temporary frontend. Its exit code alone cannot
report assertion failures, so the child writes a result after the last test.
"""

import argparse
import base64
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
KARAOKE = r"{\k20}歌{\kf30}詞"
DRAWING = r"{\an7\pos(10,20)\p1}m 0 0 l 30 0 30 40 0 40"
TEXTS = ['原文', 'second', KARAOKE, DRAWING]


class Project(unittest.TestCase):
    def request(self, op, *, reject=False, **fields):
        with socket.create_connection(self.address, timeout=10) as client:
            data = json.dumps(dict(fields, op=op, token=self.token), ensure_ascii=False)
            client.sendall(data.encode() + b'\n')
            with client.makefile('rb') as stream:
                reply = json.loads(stream.readline())
        self.assertIs(reply['ok'], not reject, (op, reply.get('error')))
        return reply

    def setUp(self):
        file = Path.cwd() / (self._testMethodName + ' 字幕.ass')
        header = ('[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 180\n'
                  '[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n')
        file.write_text(header + ''.join(
            f'Dialogue: 0,0:00:0{i}.00,0:00:0{i}.90,Default,,0,0,0,,{text}\n'
            for i, text in enumerate(TEXTS, 1)), encoding='utf-8')
        self.request('open', kind='subtitle', path=str(file))
        self.ids = [row['id'] for row in self.rows()]
        self.assertEqual(self.texts(), TEXTS)
        self.addCleanup(self.request, 'notice_discard')

    def rows(self):
        return self.request('snapshot')['lines']

    def texts(self):
        return [row['text'] for row in self.rows()]

    def test_atomic_edit_undo_redo(self):
        a, b = self.ids[:2]
        self.request('edit', id=a, ids=[b, -1], text='bad', reject=True)
        self.assertEqual(self.texts(), TEXTS)
        self.request('edit', id=a, ids=[b, b], text='共同')
        expected = ['共同', '共同', KARAOKE, DRAWING]
        self.assertEqual(self.texts(), expected)
        for name, texts in [('edit/undo', TEXTS), ('edit/redo', expected)]:
            self.request('command', name=name)
            self.assertEqual(self.texts(), texts)

    def test_non_destructive_translation(self):
        a, b = self.ids[:2]
        self.request('select', id=b, ids=[a, b])
        state = self.request('translation', action='inspect', id=a, block=0)
        self.assertEqual(state['text'], TEXTS[0])
        snapshot = self.request('snapshot')
        self.assertEqual(snapshot['active'], b)
        self.assertCountEqual(snapshot['selected'], [a, b])
        self.request('edit', id=a, text='新版')
        self.request('translation', action='commit', id=a, block=0, expected=state['text'],
                     text='过期', reject=True)
        self.assertEqual(self.texts()[0], '新版')
        self.request('translation', action='preview', id=a, block=0, expected='新版', text='甲\r\n乙')
        self.assertEqual(self.texts()[0], r'甲\N乙')

    def test_selection_timing_and_properties(self):
        b = self.ids[1]
        self.request('select', id=b, ids=[b])
        self.request('line_fields', ids=[b], fields={'actor': '声優', 'style': '不存在'}, reject=True)
        self.assertEqual(self.rows()[1]['actor'], '')
        self.request('line_fields', ids=[b], fields={'actor': '声優'})
        self.request('shift_times', action='apply', mode=1, fields=0, amount=250,
                     by_time=True, backward=False)
        rows = self.rows()
        self.assertEqual(rows[1]['actor'], '声優')
        self.assertEqual([row['start'] for row in rows], [1000, 2250, 3000, 4000])
        self.assertEqual(rows[1]['end'], 3150)

    def test_search_selection_and_status(self):
        a = self.ids[0]
        self.request('select', id=a, ids=[a])
        self.request('search', action='replace_all', find='.+', replace_with='changed',
                     field=0, mode=2, match_case=False, use_regex=True, ignore_comments=True,
                     only_selection=True, skip_tags=False)
        self.assertEqual(self.texts(), ['changed', *TEXTS[1:]])
        snapshot = self.request('snapshot')
        for _ in range(3):
            playback = self.request('playback')
            self.assertFalse(playback['pending_events'])
            self.assertEqual(playback['events_revision'], snapshot['events_revision'])

    def test_save_reopen_effects(self):
        before = self.request('snapshot')['file']
        self.request('script_info', fields={'Title': '字幕回归'})
        self.request('save_as', path=str(Path(before) / 'bad.ass'), overwrite=True, reject=True)
        snapshot = self.request('snapshot')
        self.assertTrue(snapshot['modified'])
        self.assertEqual(snapshot['file'], before)
        output = str(Path.cwd() / '另存为.ass')
        self.request('save_as', path=output, overwrite=True)
        self.assertFalse(self.request('snapshot')['modified'])
        self.request('open', kind='subtitle', path=output)
        self.assertEqual(self.texts(), TEXTS)
        self.assertEqual(self.request('document')['info']['Title'], '字幕回归')
        commands = {item['name']: item for item in self.request('catalog')['commands']}
        self.assertEqual(commands['recent/subtitle/0']['label'], Path(output).name)

    def test_style_preview_and_attachments(self):
        result = self.request('style_preview', fields={}, width='320', height='180')
        image = base64.b64decode(result['image'], validate=True)
        self.assertEqual(image[:8], b'\x89PNG\r\n\x1a\n')
        source = Path.cwd() / 'preview.png'
        source.write_bytes(image)
        added = self.request('attachments', action='add', group='graphic', paths=[str(source)])
        dest = Path.cwd() / 'extracted.png'
        options = dict(items=added['items'], revision=added['revision'])
        self.request('attachments', action='extract', path=str(dest), directory=False, **options)
        self.assertEqual(dest.read_bytes(), image)
        dest.write_bytes(b'keep')
        self.request('attachments', action='extract', path=str(dest), directory=False,
                     reject=True, **options)
        self.assertEqual(dest.read_bytes(), b'keep')
        self.request('attachments', action='delete', **options)
        self.assertEqual(self.request('attachments', action='state')['items'], [])

    def test_resample_drawing(self):
        args = dict(action='apply', source_x=320, source_y=180, dest_x=640, dest_y=360,
                    ar_mode=0, left=0, right=0, top=0, bottom=0, source_matrix='', dest_matrix='')
        self.request('resample', **args, expected_source=[640, 360], reject=True)
        self.assertEqual(self.texts(), TEXTS)
        self.request('resample', **args, expected_source=[320, 180])
        self.assertEqual(self.request('document')['info']['PlayResX'], '640')
        self.assertIn(r'\pos(20,40)', self.texts()[3])
        self.assertIn('60 80', self.texts()[3])
        self.assertEqual(self.texts()[2], KARAOKE)


def run_host(build):
    with tempfile.TemporaryDirectory(dir=build) as folder:
        work = Path(folder)
        host = work / 'aegisub'
        shutil.copy2(build / host.name, host)
        client = work / 'aegisub-gpui-prototype'
        shutil.copyfile(__file__, client)
        client.chmod(0o700)
        env = dict(os.environ, HOME=folder, CFFIXED_USER_HOME=folder, TMPDIR=folder,
                   XDG_CONFIG_HOME=folder, XDG_CACHE_HOME=folder)
        key = 'DYLD_LIBRARY_PATH' if sys.platform == 'darwin' else 'LD_LIBRARY_PATH'
        dirs = [build, build / 'subprojects/icu/source', build / 'subprojects/icu/source/data']
        env[key] = os.pathsep.join([str(p) for p in dirs if p.exists()] + env.get(key, '').split())
        result = subprocess.run([host], env=env, cwd=work, timeout=90, stdout=subprocess.PIPE)
        if result.returncode or not (work / 'passed').exists():
            raise SystemExit('Host integration failed or the test frontend exited early')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('build', nargs='?', type=Path)
    parser.add_argument('--lua-tree', type=Path, help='LuaRocks tree with busted for Lua 5.1 if Meson did not register automation')
    parser.add_argument('--bridge', help=argparse.SUPPRESS)
    parser.add_argument('--token', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.bridge:
        host, port = args.bridge.rsplit(':', 1)
        Project.address = (host, int(port))
        Project.token = args.token
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(Project)
        if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful():
            Path('passed').touch()
        return
    if not args.build or os.name != 'posix':
        parser.error('Provide a macOS or Linux Meson build directory')
    build = args.build.resolve()
    suites = json.loads((build / 'meson-info/intro-tests.json').read_text())
    names = {entry['name'] for entry in suites if 'Aegisub' in entry['suite']}
    if not {'gtest main', 'luajit-52'} <= names:
        parser.error('Configure Meson with -Dtests=true')
    registered = any(entry['name'] == 'automation' for entry in suites)
    subprocess.run(['cargo', 'test', '--locked', '--manifest-path', ROOT / 'gpui-prototype/Cargo.toml'], check=True)
    subprocess.run(['meson', 'compile', '-C', build, 'aegisub:executable'], check=True)
    subprocess.run(['meson', 'test', '-C', build, '--suite', 'Aegisub', '--print-errorlogs'], check=True)
    run_host(build)
    if not registered:
        if not args.lua_tree:
            print('SKIP automation: install busted for Lua 5.1 and reconfigure Meson or pass --lua-tree')
            return
        tree = args.lua_tree.resolve()
        modules = tree / 'share/lua/5.1'
        cwd = ROOT / 'automation'
        env = dict(os.environ, PWD=str(cwd), LUA_PATH=f'{modules}/?.lua;{modules}/?/init.lua;;',
                   LUA_CPATH=f'{tree}/lib/lua/5.1/?.so;;')
        subprocess.run(['meson', 'compile', '-C', build, 'aegisub-lua'], check=True)
        subprocess.run([build / 'automation/tests/aegisub-lua', 'tests/busted.lua', '-p', 'moon',
                        'tests/modules'], cwd=cwd, env=env, check=True)


if __name__ == '__main__':
    main()
