/**
 * What the owner pastes into Figure Studio to connect it: this site's address and its key, in one
 * line (`https://site.example#mfs_…`). The address is where this page reaches the site's API.
 */
export function studioConnectionCode(siteOrigin: string, token: string): string {
  return `${siteOrigin.replace(/\/+$/, '')}#${token}`
}
