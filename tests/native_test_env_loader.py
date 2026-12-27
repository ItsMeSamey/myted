#!/usr/bin/python3
"""Pure loader/argv assertions; never launch Qt, D-Bus or a fixture."""
import contextlib
import hashlib
import io
import os
from pathlib import Path
import runpy
import sys
import tempfile
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
loader = runpy.run_path(str(ROOT/'scripts/run_native_test_env.py'))
verified_helper = loader['verified_helper']
test_pin = loader['test_pin']
main = loader['main']
commit, digest = test_pin()
source = verified_helper()
assert hashlib.sha256(source).hexdigest() == digest


def rejected(call):
    try:
        call()
    except (OSError, ValueError):
        return
    raise AssertionError('invalid native test input admitted')


with tempfile.TemporaryDirectory(prefix='tt-') as tmp:
    root = Path(tmp)
    lock = root/'test.lock'
    lock.write_bytes((ROOT/'ui.test.lock').read_bytes())
    helper = root/'helper.py'
    helper.write_bytes(source)
    assert test_pin(lock) == (commit, digest)
    assert verified_helper(lock, helper) == source
    alias = root/'alias.lock'
    alias.symlink_to(lock)
    rejected(lambda: test_pin(alias))
    lock.write_bytes(lock.read_bytes()+b'\n')
    rejected(lambda: test_pin(lock))
    lock.write_bytes((ROOT/'ui.test.lock').read_bytes())
    helper.write_bytes(b'raise RuntimeError("unverified helper executed")\n')
    with patch.dict(os.environ, SMALLTHINGZ_UI_TEST_HELPER=str(helper)), \
         patch('sys.argv', ['run_native_test_env.py', '--pin']), \
         contextlib.redirect_stdout(io.StringIO()) as output, patch('os.execve') as execute:
        assert main() == 0
        assert output.getvalue().strip() == commit+' '+digest
        execute.assert_not_called()
    with patch.dict(os.environ, SMALLTHINGZ_UI_TEST_HELPER=str(helper)), \
         patch('sys.argv', ['run_native_test_env.py']), \
         contextlib.redirect_stderr(io.StringIO()):
        assert main() == 2  # Refuse before executing any helper byte.
    helper.write_bytes(source)
    assert verified_helper(lock, helper) == source

    argv = ['run_native_test_env.py', '--root', str(root), '--profile',
            'offscreen', '--flag', 'MYTED_SCROLL_END_SMOKE', '--', '/product/myted']
    inherited = {'SMALLTHINGZ_UI_TEST_HELPER': str(helper), 'DISPLAY': 'host',
                 'WAYLAND_DISPLAY': 'host', 'DBUS_SESSION_BUS_ADDRESS': 'host',
                 'LD_PRELOAD': 'host', 'HOME': 'host', 'MYTED_SMOKE': 'host'}
    with patch.dict(os.environ, inherited), patch('sys.argv', argv), \
         patch('os.execve') as execute:
        assert main() == 0
    execute.assert_called_once()
    executable, actual_argv, env = execute.call_args.args
    assert executable == '/product/myted' and actual_argv == [executable]
    assert env['MYTED_SCROLL_END_SMOKE'] == '1'
    assert env['QT_QPA_PLATFORM'] == 'offscreen'
    assert env['HOME'] == str(root/'home')
    assert env['TMPDIR'] == str(root/'tmp')
    assert env['DBUS_SESSION_BUS_ADDRESS'] == 'unix:path='+str(root/'runtime/no-session-bus')
    assert env['DBUS_SYSTEM_BUS_ADDRESS'] == 'unix:path='+str(root/'runtime/no-system-bus')
    assert not ({'DISPLAY','WAYLAND_DISPLAY','LD_PRELOAD','SMALLTHINGZ_UI_TEST_HELPER',
                 'MYTED_SMOKE','MYTERM_PRIVATE_TEST_BUS'} & env.keys())
    for name in ('home','tmp','runtime','config','cache','data','state'):
        assert (root/name).stat().st_mode & 0o777 == 0o700

print('PASS pinned native test helper loader, rejected bad inputs, exact MyTed offscreen argv/environment')
