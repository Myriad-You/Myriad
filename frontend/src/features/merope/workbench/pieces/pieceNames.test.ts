import type { PieceWords } from './pieceNames.ts'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { pieceRows } from './edits.ts'
import { bodyReferences, hostOf, rowName } from './pieceNames.ts'

const words: PieceWords = {
  roles: { headwear: '头饰', earwear: '耳饰', neckwear: '颈饰', topwear: '上衣', bottomwear: '下装', legwear: '袜子', footwear: '鞋', objects: '手里拿的东西' },
  hosts: { head: '头上', ears: '耳朵上', neck: '脖子上', body: '身上', waist: '腰上', legs: '腿上', feet: '脚上', hands: '手上', frontHair: '前发上', backHair: '后发上', face: '脸上', piece: '「{name}」上' },
  body: {},
}

test('an old split hangs accessories by what they are; clothes are worn, not hung', () => {
  const playback = { version: 7, layers: [
    { name: 'topwear', role: 'topwear' },
    { name: 'recovered-earwear', role: 'earwear' },
    { name: 'headwear', role: 'headwear' },
  ] }
  const rows = pieceRows(playback)
  assert.deepEqual(rows.map(row => [rowName(row, words), hostOf(row, playback, rows, words)]), [
    ['上衣', null],
    ['耳饰', '耳朵上'],
    ['头饰', '头上'],
  ])
})

test('a piece table says what a piece hangs on: the body, another piece, or nothing', () => {
  const playback = {
    version: 9,
    layers: [
      { name: 'topwear:collar', role: 'topwear', piece: 'topwear:collar' },
      { name: 'topwear:bow', role: 'topwear', piece: 'topwear:bow' },
      { name: 'earwear:cage@l', role: 'earwear', piece: 'earwear:cage@l' },
    ],
    pieces: { pieces: [
      { id: 'topwear:collar', label: '水手领', kind: 'garment', host: null },
      { id: 'topwear:bow', label: '领结', kind: 'accessory', host: 'topwear:collar' },
      { id: 'earwear:cage@l', label: '鸟笼耳饰', kind: 'accessory', host: 'ears@l' },
    ] },
  }
  const rows = pieceRows(playback)
  assert.deepEqual(rows.map(row => hostOf(row, playback, rows, words)), [null, '「水手领」上', '耳朵上'])
})

test('a piece goes in front of or behind the body parts this package has, by name or by kind', () => {
  assert.deepEqual(bodyReferences({ layers: [
    { name: 'front-hair-1', role: 'front-hair' },
    { name: 'face', role: 'face' },
    { name: 'neck', role: 'neck' },
  ] }), ['front-hair', 'face', 'neck'])
})
