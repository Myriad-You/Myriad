// What the panel calls a piece and what it hangs on, in the page's words.

import type { EditableRole, PieceRow } from './edits'

export interface PieceWords {
  roles: Record<EditableRole, string>
  hosts: Record<HostWord, string>
  body: Record<string, string>
}

export type HostWord = 'head' | 'ears' | 'neck' | 'body' | 'waist' | 'legs' | 'feet' | 'hands' | 'frontHair' | 'backHair' | 'face' | 'piece'

/** A row's name: its own label, else what kind of thing it is, numbered among its kind. */
export function rowName(row: PieceRow, words: Pick<PieceWords, 'roles'>): string {
  const name = row.label ?? words.roles[row.role]
  return row.ordinal === undefined ? name : `${name} ${row.ordinal}`
}

/** The body places a piece table's `host` names (the import pipeline's piece contract). */
const BODY_HOSTS: Record<string, HostWord> = {
  'front-hair': 'frontHair',
  'back-hair': 'backHair',
  'face': 'face',
  'ears@l': 'ears',
  'ears@r': 'ears',
  'neck': 'neck',
  'torso': 'body',
  'waist': 'waist',
  'handwear@l': 'hands',
  'handwear@r': 'hands',
  'legwear@l': 'legs',
  'legwear@r': 'legs',
  'footwear@l': 'feet',
  'footwear@r': 'feet',
}

/** Where a piece of a package split the old way hangs, by what it is. Clothes are worn, not hung. */
const ROLE_HOSTS: Partial<Record<EditableRole, HostWord>> = {
  headwear: 'head',
  earwear: 'ears',
  neckwear: 'neck',
  objects: 'hands',
}

/**
 * What a row hangs on: its piece's `host` from the piece table, else what its kind hangs on; null
 * for clothes worn on the body. `piece` words get `{name}` filled with the host piece's name.
 */
export function hostOf(row: PieceRow, playback: unknown, rows: readonly PieceRow[], words: PieceWords): string | null {
  const table = (playback as { pieces?: { pieces?: unknown } } | null)?.pieces?.pieces
  const entry = Array.isArray(table)
    ? (table as { id?: unknown, host?: unknown }[]).find(piece => piece?.id === row.target)
    : undefined
  if (entry && 'host' in entry) {
    if (typeof entry.host !== 'string') return null
    const body = BODY_HOSTS[entry.host]
    if (body) return words.hosts[body]
    const hostRow = rows.find(other => other.target === entry.host)
    return hostRow ? words.hosts.piece.replace('{name}', rowName(hostRow, words)) : null
  }
  const byRole = ROLE_HOSTS[row.role]
  return byRole ? words.hosts[byRole] : null
}

/** Layers named for the body that a piece may be put in front of or behind, when the package has them. */
export const BODY_REFERENCES = ['front-hair', 'back-hair', 'face', 'neck'] as const

/** Body references this package has: a layer of that name, or of that role. */
export function bodyReferences(playback: { layers: readonly { name: string, role?: string }[] }): string[] {
  return BODY_REFERENCES.filter(name => playback.layers.some(layer => layer.name === name || layer.role === name))
}
