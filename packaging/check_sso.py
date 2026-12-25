"""Run a bundled OpenConnect against a fake browser sign-in on loopback.

The fake server demands external-browser SSO. The client is given the same dead
browser path the application always passes, and must fail without starting
anything. Nothing leaves this computer and the credentials are synthetic.
"""
import http.server
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import tempfile
import threading
import time

# The value the runtime passes to every OpenConnect it starts.
DEAD_BROWSER = '/nonexistent'
XML = '''<?xml version="1.0" encoding="UTF-8"?>
<config-auth client="vpn" type="auth-request" aggregate-auth-version="2">
<opaque is-for="sg"><tunnel-group>T</tunnel-group><config-hash>1</config-hash></opaque>
<auth id="main"><title>Login</title><message>Continue in the browser.</message><banner></banner>
<sso-v2-login>{url}/start</sso-v2-login><sso-v2-login-final>{url}/final</sso-v2-login-final>
<sso-v2-logout>{url}/out</sso-v2-logout><sso-v2-logout-final>{url}/done</sso-v2-logout-final>
<sso-v2-token-cookie-name>acSamlv2Token</sso-v2-token-cookie-name>
<sso-v2-error-cookie-name>acSamlv2Error</sso-v2-error-cookie-name>
<sso-v2-browser-mode>external</sso-v2-browser-mode>
<form><input type="sso" name="sso-token"></input></form></auth></config-auth>'''


def require_option(openconnect, env=None):
    result = subprocess.run([str(openconnect), '--help'], capture_output=True, text=True,
                            timeout=60, env=env)
    if '--external-browser' not in result.stdout + result.stderr:
        raise RuntimeError('Bundled OpenConnect has no --external-browser option.')


def sign_in(command, env, limit=60, settle=3):
    """True if the client reports that it could not start the browser.

    OpenConnect then keeps waiting for a browser callback, so it is stopped here.
    """
    client = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True, errors='replace', env=env)
    watchdog = threading.Timer(limit, client.kill)
    watchdog.start()
    try:
        try:
            client.stdin.write('synthetic\n')
            client.stdin.close()
        except OSError:
            pass  # The client already exited; its output says why.
        for line in client.stdout:
            if 'Failed to spawn external browser' in line:
                time.sleep(settle)  # A browser that did start needs a moment to connect.
                return True
        return False
    finally:
        watchdog.cancel()
        client.kill()
        client.wait()
        client.stdout.close()


def server(handler):
    httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
    httpd.daemon_threads = True
    return httpd


def check(openconnect):
    env = None if os.name == 'nt' else {'LC_ALL': 'C', 'PATH': '/usr/bin:/bin'}
    require_option(openconnect, env)
    openssl = shutil.which('openssl')
    if not openssl:
        raise RuntimeError('openssl is needed for the loopback sign-in check.')
    asked, opened = [], []

    class Browser(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            opened.append(1)
            self.send_error(404)

        def log_message(self, *args):
            pass

    with tempfile.TemporaryDirectory(prefix='rs-termix-sso-') as temporary:
        certificate, key = Path(temporary, 'ca.pem'), Path(temporary, 'key.pem')
        subprocess.run([openssl, 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
                        '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1',
                        '-keyout', str(key), '-out', str(certificate)],
                       check=True, capture_output=True, timeout=60)
        trap = server(Browser)
        body = XML.format(url=f'http://127.0.0.1:{trap.server_port}').encode()

        class Gateway(http.server.BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def do_POST(self):
                self.rfile.read(min(int(self.headers.get('Content-Length', 0)), 65536))
                asked.append(1)
                self.send_response(200)
                self.send_header('Content-Type', 'text/xml')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            do_GET = do_POST

            def log_message(self, *args):
                pass

        gateway = server(Gateway)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        gateway.socket = context.wrap_socket(gateway.socket, server_side=True)
        servers = (trap, gateway)
        for httpd in servers:
            threading.Thread(target=httpd.serve_forever, daemon=True).start()
        try:
            refused = sign_in(
                [str(openconnect), '--protocol=anyconnect', '--authenticate', '--no-proxy',
                 '--passwd-on-stdin', '--external-browser=' + DEAD_BROWSER,
                 '--cafile', str(certificate), '--user', 'synthetic', '--',
                 f'127.0.0.1:{gateway.server_port}'], env)
        finally:
            for httpd in servers:
                httpd.shutdown()
                httpd.server_close()
    if not asked:
        raise RuntimeError('Sign-in check: OpenConnect never reached the fake server.')
    if opened:
        raise RuntimeError('Sign-in check: a browser was started.')
    if not refused:
        raise RuntimeError('Sign-in check: OpenConnect did not report the refused browser.')


if __name__ == '__main__':
    import sys
    check(sys.argv[1])
    print('Browser sign-in was refused and nothing was started.')
