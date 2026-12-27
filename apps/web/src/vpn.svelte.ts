// The one VPN status of the runtime, for the top bar and the Network page.
import type { NetworkRow, VpnStage, VpnStatus } from './types';

/** On its way: the switch is busy, and the page asks every second. */
const BUSY: VpnStage[] = [
  'resolving',
  'signing-in',
  'approval',
  'configuring',
  'reconnecting',
  'disconnecting',
];
export const isBusy = (stage: VpnStage | undefined) =>
  !!stage && BUSY.includes(stage);

let status = $state.raw<VpnStatus | null>(null),
  profiles = $state(0),
  received = $state(0);
let tunnels = $state(0);
export const vpn = {
  get status() {
    return status;
  },
  /** How many VPN profiles are saved. */
  get profiles() {
    return profiles;
  },
  /** How many tunnels run. */
  get tunnels() {
    return tunnels;
  },
  /** When the status arrived. */
  get received() {
    return received;
  },
};

// A slow answer must not bring back an older state. Take a stamp before asking,
// or for an action when it is done.
let clock = 0,
  accepted = 0;
export const stamp = () => ++clock;

export function acceptVpn(at: number, next: VpnStatus | null) {
  if (at < accepted) return;
  accepted = at;
  status = next;
  received = Date.now();
}
/** All rows but one are off, because only one VPN runs at a time. */
export function acceptRows(at: number, rows: NetworkRow[]) {
  profiles = rows.filter((row) => row.vpn).length;
  if (at >= accepted)
    tunnels = rows.filter((row) => !row.vpn && row.running).length;
  acceptVpn(
    at,
    rows.find((row) => row.vpn && row.vpn.stage !== 'off')?.vpn ?? null,
  );
}

/** For the top bar. Undefined without a VPN profile. */
export function chip(): {
  text: string;
  dot: 'on' | 'busy' | 'warn' | 'bad' | 'off';
} | void {
  if (!profiles) return;
  switch (status?.stage) {
    case undefined:
    case 'off':
      return { text: 'VPN off', dot: 'off' };
    case 'failed':
      return { text: 'VPN off', dot: 'bad' };
    case 'connected':
      return { text: status.name, dot: 'on' };
    case 'needs-sign-in':
      return { text: 'VPN: sign in', dot: 'warn' };
    case 'reconnecting':
      return { text: 'Reconnecting…', dot: 'busy' };
    case 'disconnecting':
      return { text: 'Disconnecting…', dot: 'busy' };
    default:
      return { text: 'Connecting…', dot: 'busy' };
  }
}
