// Texts, checks and files of the Network page.
import { bytes, duration } from '../lib/format';
import { isBusy } from '../vpn.svelte';
import type {
  DataFile,
  Host,
  ImportFiles,
  NetworkListing,
  NetworkRow,
  NetworkSpec,
  VpnImport,
  VpnRouting,
  VpnStatus,
} from '../types';

/** What the page keeps on every failed request to `/api/network`. */
export type Failure = Error & {
  status?: number;
  body?: {
    code?: string;
    saved?: string;
    review?: string;
    id?: string;
    name?: string;
  };
};
export const message = (error: unknown) =>
  error instanceof Error ? error.message : 'The request failed.';

// In the order they are offered, each with the app that people know.
export const PROTOCOLS = [
  {
    value: 'anyconnect',
    name: 'AnyConnect',
    label: 'AnyConnect (Cisco Secure Client, ocserv)',
  },
  {
    value: 'gp',
    name: 'GlobalProtect',
    label: 'GlobalProtect (Palo Alto GlobalProtect)',
  },
  {
    value: 'pulse',
    name: 'Pulse',
    label: 'Pulse (Pulse or Ivanti Secure)',
  },
  { value: 'nc', name: 'NC', label: 'NC (Juniper Network Connect)' },
  { value: 'fortinet', name: 'Fortinet', label: 'Fortinet (FortiClient)' },
  { value: 'f5', name: 'F5', label: 'F5 (BIG-IP Edge Client)' },
  { value: 'array', name: 'Array', label: 'Array (Array Networks)' },
];
export const SYSTEMS = [
  { value: '', label: 'The real one' },
  { value: 'linux', label: 'Linux' },
  { value: 'linux-64', label: 'Linux, 64 bit' },
  { value: 'win', label: 'Windows' },
  { value: 'mac-intel', label: 'macOS' },
  { value: 'android', label: 'Android' },
  { value: 'apple-ios', label: 'iOS' },
];
export const MATERIAL: Record<string, string> = {
  ca: 'Certificate authority',
  cert: 'Client certificate',
  key: 'Private key',
  pkcs12: 'Certificate and key (PKCS#12)',
  'extra-certs': 'Additional certificates',
  crl: 'Revocation list',
  'tls-auth': 'TLS authentication key',
  'tls-crypt': 'TLS encryption key',
  'tls-crypt-v2': 'TLS encryption key',
};

export const VPN_OFF = 'VPN is off for this server.';
export const isVpn = (spec: NetworkSpec) =>
  spec.kind === 'openconnect' || spec.kind === 'openvpn';
export const setupOf = (listing: NetworkListing, kind: NetworkSpec['kind']) =>
  kind === 'openvpn' ? listing.setup.openvpn : listing.setup.openconnect;
/** Only NetworkManager cannot leave the routing to the server. */
export const onLinux = (listing: NetworkListing) =>
  !/windows|macos/i.test(listing.keyringLabel);
export function rememberReason(listing: NetworkListing) {
  if (listing.keyringAvailable) return undefined;
  const { openvpn, openconnect } = listing.setup;
  if (openvpn?.startsWith(VPN_OFF)) return openvpn;
  if (openvpn && openconnect) return 'Set up VPN on this computer first.';
  return onLinux(listing)
    ? 'Install libsecret-tools to remember passwords.'
    : `${listing.keyringLabel} is not available.`;
}

// ---- Status ----

const ROUTED = {
  all: 'All traffic',
  'all-ipv4': 'All IPv4 traffic',
  'vpn-only': "Only the VPN's networks",
};
export function vpnText(status: VpnStatus, now: number): string {
  switch (status.stage) {
    case 'off':
      return 'Not connected';
    case 'resolving':
      return 'Finding the server…';
    case 'signing-in':
      return status.asking ? 'Waiting for your answer' : 'Signing in…';
    case 'approval':
      return 'Waiting for approval from your system…';
    case 'configuring':
      return 'Setting up the connection…';
    case 'connected': {
      const { since, bytesIn, bytesOut, address, routing } = status;
      return [
        'Connected',
        address,
        // The clock of the runtime can be a little ahead.
        since !== undefined && duration(Math.max(now - since, 1000)),
        bytesIn !== undefined &&
          bytesOut !== undefined &&
          `↓ ${bytes(bytesIn)} ↑ ${bytes(bytesOut)}`,
        routing && ROUTED[routing],
      ]
        .filter(Boolean)
        .join(' · ');
    }
    case 'reconnecting': {
      if (!status.attempt) return 'No answer from the VPN server. Waiting…';
      const wait = status.retryInMs;
      const when =
        wait === undefined
          ? 'now'
          : `in ${Math.max(Math.ceil(wait / 1000), 1)} s`;
      return `Connection lost. Trying again ${when} (attempt ${status.attempt}).`;
    }
    case 'disconnecting':
      return 'Disconnecting…';
    default:
      return status.error?.message ?? 'The VPN failed unexpectedly.';
  }
}
/** The same without what changes all the time, to be read out. */
export function vpnWord(status: VpnStatus) {
  if (status.stage === 'connected') return 'Connected';
  if (status.stage === 'reconnecting') return 'Connection lost. Reconnecting';
  // An alert says these.
  if (status.stage === 'failed' || status.stage === 'needs-sign-in') return '';
  return vpnText(status, 0).replace(/…$/, '');
}
export function vpnDot(status: VpnStatus) {
  if (isBusy(status.stage)) return 'busy';
  if (status.stage === 'connected') return 'on';
  if (status.stage === 'needs-sign-in') return 'warn';
  return status.stage === 'failed' ? 'bad' : 'off';
}

export type Remedy = {
  label: string;
  run: 'connect' | 'edit' | 'file' | 'help' | 'desktop';
};
const REMEDIES: Record<string, Remedy> = {
  'needs-sign-in': { label: 'Sign in', run: 'connect' },
  'approval-needed': { label: 'Connect', run: 'connect' },
  rejected: { label: 'Sign in', run: 'connect' },
  'passphrase-wrong': { label: 'Sign in', run: 'connect' },
  'certificate-unknown': { label: 'Check certificate', run: 'connect' },
  'certificate-changed': { label: 'Check certificate', run: 'connect' },
  'certificate-needed': { label: 'Edit', run: 'edit' },
  'challenge-unsupported': { label: 'Setup help', run: 'help' },
  dns: { label: 'Edit', run: 'edit' },
  refused: { label: 'Edit', run: 'edit' },
  timeout: { label: 'Edit', run: 'edit' },
  tls: { label: 'Edit', run: 'edit' },
  'plugin-outdated': { label: 'Setup help', run: 'help' },
  permission: { label: 'Setup help', run: 'help' },
  'client-missing': { label: 'Setup help', run: 'help' },
  'material-missing': { label: 'Add file', run: 'file' },
  'key-locked': { label: 'Add file', run: 'file' },
  'key-access': { label: 'Setup help', run: 'help' },
  'profile-changed': { label: 'Review', run: 'connect' },
};
/** The one button of a VPN row that needs something. */
export function remedy(
  row: NetworkRow,
  status: VpnStatus,
  desktopSignIn: boolean,
): Remedy | undefined {
  if (status.stage === 'off')
    return row.missing?.length ? REMEDIES['material-missing'] : undefined;
  if (status.stage !== 'failed' && status.stage !== 'needs-sign-in') return;
  const code = status.error?.code ?? '';
  if (code === 'sso-unsupported')
    return desktopSignIn && row.profile.spec.kind === 'openconnect'
      ? { label: 'Desktop sign-in', run: 'desktop' }
      : undefined;
  return REMEDIES[code] ?? { label: 'Try again', run: 'connect' };
}

const PLUGIN =
  'The package is named network-manager-openvpn on Debian and Ubuntu, and NetworkManager-openvpn on Fedora and others.';
/** What "Setup help" shows. */
export function helpFor(
  row: NetworkRow,
  status: VpnStatus,
  listing: NetworkListing,
) {
  const text = vpnText(status, 0);
  switch (status.error?.code) {
    case 'client-missing':
      return [setupOf(listing, row.profile.spec.kind) ?? text];
    case 'permission':
      return [
        text,
        'Without a desktop session on that computer, the account needs the polkit actions org.freedesktop.NetworkManager.network-control and org.freedesktop.NetworkManager.settings.modify.own.',
      ];
    case 'key-access':
      return [
        text,
        'With SELinux, files of the type home_cert_t have to be readable for NetworkManager.',
      ];
    default:
      return [text, PLUGIN];
  }
}

/** "GlobalProtect · vpn.example.com · as ada" */
export function vpnCaption(spec: NetworkSpec) {
  let server = (spec.gateway ?? '').replace(/^https:\/\//, '');
  let type = PROTOCOLS.find((p) => p.value === spec.protocol)?.name;
  if (spec.openvpn) {
    type = 'OpenVPN';
    const [first, ...more] = spec.openvpn.remotes;
    server = first ? hostPort(first.host, first.port) : '';
    if (more.length) server += ` and ${more.length} more`;
  }
  return [type, server, spec.username && `as ${spec.username}`]
    .filter(Boolean)
    .join(' · ');
}

const hostPort = (host: string, port?: number) =>
  `${host.includes(':') ? `[${host}]` : host}:${port}`;
export function tunnelRoute(spec: NetworkSpec, hosts: Host[]) {
  const host = spec.host;
  const via = hosts.find((h) => h.id === host?.id)?.name || host?.address || '';
  const target = hostPort(spec.target ?? '', spec.targetPort);
  if (spec.kind === 'remote')
    return `${via} port ${spec.listenPort} → ${target} from this device`;
  const listen = hostPort('127.0.0.1', spec.listenPort);
  return spec.kind === 'dynamic'
    ? `${listen} → SOCKS proxy through ${via}`
    : `${listen} → ${target} through ${via}`;
}
export const TUNNEL_STATES: Record<string, string> = {
  stopped: 'Stopped',
  starting: 'Connecting…',
  running: 'Running',
  reconnecting: 'Reconnecting…',
  stopping: 'Stopping…',
  'needs-login': 'Needs sign-in',
  failed: 'Failed',
};

// ---- What the form checks before the server does ----

const size = (text: string) => new TextEncoder().encode(text).length;
const label = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/i;
export function validHost(host: string) {
  if (host.includes(':')) {
    try {
      return !!new URL(`http://[${host}]`).hostname;
    } catch {
      return false;
    }
  }
  const name = host.replace(/\.$/, '');
  return (
    !!name && name.length <= 253 && name.split('.').every((l) => label.test(l))
  );
}
/** As `valid_gateway` in the core. */
export function validServer(text: string) {
  if (size(text) > 2048) return false;
  const [authority, ...path] = text.replace(/^https:\/\//, '').split('/');
  // One slash at the end is no path.
  const parts = path.length === 1 && !path[0] ? [] : path;
  if (parts.some((p) => !/^[\w.-]+$/.test(p) || p === '.' || p === '..'))
    return false;
  const match = /^(?:\[([^\]]+)\]|([^:[\]]+))(?::(\d+))?$/.exec(authority);
  if (!match || (match[1] && !match[1].includes(':'))) return false;
  const port = match[3] === undefined ? 1 : Number(match[3]);
  return validHost(match[1] ?? match[2]) && port > 0 && port <= 65535;
}
const plainArgument = (text: string, max: number) =>
  size(text) <= max && !text.startsWith('-') && !/\p{Cc}/u.test(text);

export const ERRORS = {
  server: 'Enter the server address your provider gave you.',
  badServer: 'This is not a valid server address.',
  type: 'Choose the VPN type. It is usually the name of the app your provider tells you to install.',
  username: 'This username contains characters that are not allowed.',
  password: 'Passwords can have up to 1024 bytes on one line.',
  certificate: 'This is not a PEM or PKCS#12 certificate file.',
  key: 'This file has no private key. Add the key file too.',
  name: 'Another profile already uses this name.',
  badName: 'Names can have up to 100 characters on one line.',
  full: 'You can save up to 64 tunnels and VPNs.',
  active: 'Disconnect this VPN before changing it.',
};
export const checkUsername = (text: string) =>
  plainArgument(text.trim(), 256) ? undefined : ERRORS.username;
export const checkGroup = (text: string) =>
  plainArgument(text.trim(), 128)
    ? undefined
    : 'This group contains characters that are not allowed.';
export const checkSecret = (text: string) =>
  size(text) <= 1024 && !/[\r\n\0]/.test(text) ? undefined : ERRORS.password;
export function checkName(text: string, rows: NetworkRow[], id?: string) {
  const name = text.trim();
  if (size(name) > 100 || /\p{Cc}/u.test(name)) return ERRORS.badName;
  return rows.some((r) => r.profile.id !== id && r.profile.spec.name === name)
    ? ERRORS.name
    : undefined;
}
/** The server's words for the errors that the form has a text for. */
export function formError(text: string): { field?: string; text: string } {
  for (const [part, field, own] of [
    ['already uses that name', 'name', ERRORS.name],
    ['At most 64', undefined, ERRORS.full],
    ['Invalid VPN gateway', 'server', ERRORS.badServer],
    ['Invalid VPN protocol', 'type', ERRORS.type],
    ['Invalid VPN username', 'username', ERRORS.username],
    ['Stop the connection before', undefined, ERRORS.active],
    ['single-line VPN password', 'password', ERRORS.password],
    ['does not unlock this private key', 'passphrase', text],
  ] as const)
    if (text.includes(part)) return { field, text: own };
  return { text };
}
/** Moves the focus to the first field that is wrong. */
export function focusInvalid(form: HTMLElement | undefined) {
  form
    ?.querySelector<HTMLElement>('[aria-invalid="true"]:is(input, select)')
    ?.focus();
}

// ---- Files. Nothing here leaves the page before the user sends it. ----

const TEXT_MAX = 256 * 1024,
  DATA_MAX = 128 * 1024,
  BODY_MAX = 512 * 1024;
export function encode(data: Uint8Array) {
  let text = '';
  for (let i = 0; i < data.length; i += 0x8000)
    text += String.fromCharCode(...data.subarray(i, i + 0x8000));
  return btoa(text);
}
async function read(file: File) {
  if (file.size > DATA_MAX) throw new Error(`${file.name} is over 128 KiB.`);
  return new Uint8Array(await file.arrayBuffer());
}
export async function readData(file: File, name = file.name) {
  return { name, data: encode(await read(file)) };
}
/** One profile, and the certificate files that came with it. */
export async function readImport(files: File[]): Promise<ImportFiles> {
  const profiles = files.filter((file) => /\.(ovpn|conf)$/i.test(file.name));
  if (profiles.length !== 1)
    throw new Error(
      'Choose one .ovpn or .conf file. Its certificate files can come with it.',
    );
  const [profile] = profiles;
  if (profile.size > TEXT_MAX)
    throw new Error('The file is larger than 256 KiB.');
  const others = files.filter((file) => file !== profile);
  return {
    file: { name: profile.name, text: await profile.text() },
    files: await Promise.all(others.map((file) => readData(file))),
  };
}
export function checkSize(body: string) {
  if (size(body) > BODY_MAX)
    throw new Error('These files are too large together.');
}

export type Certificate = DataFile & {
  certificate: boolean;
  key: boolean;
  encrypted: boolean;
};
export async function readCertificate(file: File): Promise<Certificate> {
  const data = await read(file);
  const part = { name: file.name, data: encode(data) };
  // A DER sequence that starts with version 3 is PKCS#12.
  const long = data[1] >= 0x81 && data[1] <= 0x83 ? data[1] - 0x80 : 0;
  if (data[0] === 0x30 && data[2 + long] === 2 && data[4 + long] === 3)
    return { ...part, certificate: true, key: true, encrypted: true };
  const text = new TextDecoder().decode(data);
  return {
    ...part,
    certificate: /-----BEGIN (X509 |TRUSTED )?CERTIFICATE-----/.test(text),
    key: /-----BEGIN [A-Z ]*PRIVATE KEY-----/.test(text),
    encrypted: /ENCRYPTED PRIVATE KEY|Proc-Type: 4,ENCRYPTED/.test(text),
  };
}

// ---- Import ----

export const routingChoices = (linux: boolean) => [
  { value: 'all', label: 'Send all traffic through this VPN' },
  { value: 'vpn-only', label: "Only the VPN's own networks" },
  ...(linux ? [] : [{ value: 'server', label: 'Let the server decide' }]),
];
/** On Linux a profile that leaves it to the server behaves as `all`. */
export const shownRouting = (routing: VpnRouting, linux: boolean) =>
  linux && routing === 'server' ? 'all' : routing;
export const ROUTING_HINT =
  "If websites stop loading while connected, choose 'Only the VPN's own networks'.";
/** The warning that comes with the box "Require a server certificate". */
export const isUnchecked = (warning: string) =>
  warning.startsWith('This file does not check that the server');
export const needsPassphrase = (reply: VpnImport) =>
  reply.openvpn.needs.includes('pkcs12') ||
  reply.review.signIn.some((way) => way.startsWith('Passphrase'));
