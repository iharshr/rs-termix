"""Drive the sign-in check with small stand-in clients; nothing is downloaded."""
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

import check_sso

# A stand-in for OpenConnect: asks the fake server, then behaves as told.
CLIENT = '''#!{python}
import ssl, sys, time, urllib.request, re
if '--help' in sys.argv:
    print({help!r}); raise SystemExit(0)
ca = sys.argv[sys.argv.index('--cafile') + 1]
reply = urllib.request.urlopen('https://' + sys.argv[-1] + '/', data=b'x',
                               context=ssl.create_default_context(cafile=ca)).read().decode()
url = re.search('<sso-v2-login>(.*?)</sso-v2-login>', reply)[1]
{behaviour}
'''
REFUSE = "print('Failed to spawn external browser for ' + url, file=sys.stderr, flush=True); time.sleep(60)"
OPEN = "urllib.request.build_opener(urllib.request.ProxyHandler({{}})).open(url.replace('start', 'x'))"


@unittest.skipIf(sys.platform == 'win32' or not shutil.which('openssl'), 'needs a script shebang and openssl')
class SignInCheckTests(unittest.TestCase):
    def run_check(self, behaviour, help='--external-browser=BROWSER'):
        with tempfile.TemporaryDirectory() as temporary:
            client = Path(temporary) / 'openconnect'
            client.write_text(CLIENT.format(python=sys.executable, help=help, behaviour=behaviour))
            client.chmod(0o755)
            check_sso.check(client)

    def test_refused_browser_passes_and_the_waiting_client_is_stopped(self):
        self.run_check(REFUSE)

    def test_a_started_browser_fails(self):
        with self.assertRaisesRegex(RuntimeError, 'browser was started'):
            self.run_check("try:\n    urllib.request.urlopen(url)\nexcept Exception:\n    pass\n" + REFUSE)

    def test_a_silent_failure_or_missing_option_fails(self):
        with self.assertRaisesRegex(RuntimeError, 'did not report'):
            self.run_check('raise SystemExit(1)')
        with self.assertRaisesRegex(RuntimeError, 'no --external-browser'):
            self.run_check(REFUSE, help='--cookie')


if __name__ == '__main__':
    unittest.main()
