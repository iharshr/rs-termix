// What a private key looks like, for the drop zone. Read in memory only, and
// nothing of the key is returned but its kind.

const PEM: Record<string, string> = {
  'RSA PRIVATE KEY': 'RSA key (PEM)',
  'EC PRIVATE KEY': 'ECDSA key (PEM)',
  'DSA PRIVATE KEY': 'DSA key (PEM)',
  'PRIVATE KEY': 'PKCS #8 key',
  'ENCRYPTED PRIVATE KEY': 'PKCS #8 key with a passphrase',
};

const ALGORITHMS: Record<string, string> = {
  'ssh-ed25519': 'Ed25519',
  'ssh-rsa': 'RSA',
  'ssh-dss': 'DSA',
};

// The public part of an OpenSSH key is readable with or without a passphrase.
function openssh(body: string) {
  try {
    const head = body.replace(/\s/g, '').slice(0, 1024);
    const raw = atob(head.slice(0, head.length - (head.length % 4)));
    if (!raw.startsWith('openssh-key-v1\0')) return 'OpenSSH key';
    let at = 15;
    const number = () => {
      let value = 0;
      for (let i = 0; i < 4; i++) value = value * 256 + raw.charCodeAt(at++);
      return value;
    };
    const text = () => {
      const length = number();
      const value = raw.slice(at, at + length);
      at += length;
      return value;
    };
    const cipher = text();
    text();
    text();
    number();
    number(); // the length of the public key
    const type = text();
    const algorithm =
      ALGORITHMS[type] ?? (type.startsWith('ecdsa-') ? 'ECDSA' : '');
    return `OpenSSH ${algorithm ? `${algorithm} ` : ''}key${
      cipher === 'none' ? '' : ' with a passphrase'
    }`;
  } catch {
    return 'OpenSSH key';
  }
}

export function keyType(key: string) {
  if (key.startsWith('PuTTY-User-Key-File')) return 'PuTTY key';
  const match = /-----BEGIN ([A-Z0-9 ]+)-----([^-]*)/.exec(key);
  if (!match) return 'Unrecognized key format';
  if (match[1] === 'OPENSSH PRIVATE KEY') return openssh(match[2]);
  const kind = PEM[match[1]] ?? 'Unrecognized key format';
  return /Proc-Type:\s*4,ENCRYPTED/.test(key)
    ? `${kind} with a passphrase`
    : kind;
}
