/**
 * Where the dev and preview servers listen: this machine only (`localhost`),
 * unless `MYRIAD_DEV_LAN=1` asks for every interface, to open the dev site
 * from another device on the LAN. The dev server serves the source tree and
 * proxies to the backend, so it is not offered to the network by default.
 */
export function devServerHost(env) {
  return env.MYRIAD_DEV_LAN === '1' ? true : 'localhost'
}
