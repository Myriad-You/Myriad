import assert from 'node:assert/strict'
import test from 'node:test'
import { SpeechSegmenter } from './speechSegmenter'

function streamed(tokens: string[]): string[] {
  const splitter = new SpeechSegmenter('msg')
  const texts: string[] = []
  for (const token of tokens) {
    for (const item of splitter.push(token)) texts.push(item.text)
  }
  for (const item of splitter.end()) texts.push(item.text)
  return texts
}

function whole(text: string): string[] {
  const splitter = new SpeechSegmenter('msg')
  return [...splitter.push(text), ...splitter.end()].map((item) => item.text)
}

test('the first segment ends at a full-width comma', () => {
  assert.deepEqual(streamed(['其实我', '觉得，这个', '挺好的。']), [
    '其实我觉得，',
    '这个挺好的。',
  ])
  assert.deepEqual(whole('其实我觉得，这个挺好的。'), [
    '其实我觉得，',
    '这个挺好的。',
  ])
})

test('only the first segment ends at a comma', () => {
  assert.deepEqual(whole('我先看看。然后我想想，再告诉你结果。'), [
    '我先看看。',
    '然后我想想，再告诉你结果。',
  ])
  assert.deepEqual(whole('其实我觉得，这个挺好的，你说呢？'), [
    '其实我觉得，',
    '这个挺好的，你说呢？',
  ])
})

test('the earlier of a comma and a sentence end wins', () => {
  assert.deepEqual(whole('嗯。我想想，这个问题。'), [
    '嗯。我想想，',
    '这个问题。',
  ])
  assert.deepEqual(whole('今天天气很好。不过明天，可能下雨。'), [
    '今天天气很好。',
    '不过明天，可能下雨。',
  ])
})

test('an enumeration comma is never a cut', () => {
  assert.deepEqual(whole('苹果、香蕉、橘子、葡萄都可以。'), [
    '苹果、香蕉、橘子、葡萄都可以。',
  ])
})

test('fewer than 4 units before the comma is no cut', () => {
  assert.deepEqual(whole('我想想，再告诉你。'), ['我想想，再告诉你。'])
  assert.deepEqual(whole('好的，我知道了。'), ['好的，我知道了。'])
  assert.deepEqual(whole('Hi, there you are.'), ['Hi, there you are.'])
  // 4 units, the comma not counted.
  assert.deepEqual(whole('我想想看，再告诉你。'), ['我想想看，', '再告诉你。'])
  assert.deepEqual(whole('Well, let me see.'), ['Well,', 'let me see.'])
  // A surrogate pair is 2 units.
  assert.deepEqual(whole('😀😀，好的。'), ['😀😀，', '好的。'])
})

test('an ASCII comma cuts only once whitespace follows it', () => {
  const splitter = new SpeechSegmenter('msg')
  assert.deepEqual(splitter.push('It costs 1,'), [])
  assert.deepEqual(
    [...splitter.push('000 yen in total.'), ...splitter.end()].map(
      (item) => item.text,
    ),
    ['It costs 1,000 yen in total.'],
  )
  const waiting = new SpeechSegmenter('msg')
  assert.deepEqual(waiting.push('Well I think,'), [])
  assert.deepEqual(
    [...waiting.push(' it works.'), ...waiting.end()].map((item) => item.text),
    ['Well I think,', 'it works.'],
  )
  assert.deepEqual(whole('Well I think,it works.'), ['Well I think,it works.'])
})

test('numbers and brackets keep their commas', () => {
  assert.deepEqual(streamed(['我们选的是第１，', '２，３号。']), [
    '我们选的是第１，２，３号。',
  ])
  assert.deepEqual(whole('我们一共选了 1, 2, 3 号。'), [
    '我们一共选了 1, 2, 3 号。',
  ])
  assert.deepEqual(whole('数组 [1, 2, 3] 就是这样。'), [
    '数组 [1, 2, 3] 就是这样。',
  ])
  const splitter = new SpeechSegmenter('msg')
  assert.deepEqual(splitter.push('我们选的是第1，'), [])
  assert.deepEqual(splitter.push('2，3'), [])
  assert.deepEqual(
    [...splitter.push('号。'), ...splitter.end()].map((item) => item.text),
    ['我们选的是第1，2，3号。'],
  )
  assert.deepEqual(streamed(['一共有3个，', '都在这里。']), [
    '一共有3个，',
    '都在这里。',
  ])
  assert.deepEqual(whole('有些东西（比如这个，那个）很好。'), [
    '有些东西（比如这个，那个）很好。',
  ])
  assert.deepEqual(whole('他说「好吧，那就这样」然后走了。'), [
    '他说「好吧，那就这样」然后走了。',
  ])
  assert.deepEqual(whole('配置 {a: 1, b: 2} 写好了。'), [
    '配置 {a: 1, b: 2} 写好了。',
  ])
  assert.deepEqual(whole('括号说完了（嗯），接下来说正事。'), [
    '括号说完了（嗯），',
    '接下来说正事。',
  ])
})

test('a comma inside quotes is no cut, streamed or whole', () => {
  assert.deepEqual(streamed(['她说“我明白', '了，', '”然后就走了。']), [
    '她说“我明白了，”然后就走了。',
  ])
  assert.deepEqual(streamed(['她说「我已经', '明白了，然后', '就走了」。']), [
    '她说「我已经明白了，然后就走了」。',
  ])
  assert.deepEqual(whole('她说“好的”，然后就走了。'), [
    '她说“好的”，',
    '然后就走了。',
  ])
})

test('a table row is never cut at a comma', () => {
  assert.deepEqual(
    streamed([
      '| 名称 | 说明，',
      '备注 |\n',
      '|---|---|\n',
      '\n上面是我整理好的结果，你先看看再说吧。',
    ]),
    ['上面是我整理好的结果，', '你先看看再说吧。'],
  )
  assert.deepEqual(
    streamed([
      '表：\n| 名称 | 说明，',
      '备注 |\n|---|---|\n\n上面是我整理好的结果，你先看看吧。',
    ]),
    ['表：\n上面是我整理好的结果，', '你先看看吧。'],
  )
})

test('with no sentence end, the earlier of a comma and a newline wins', () => {
  assert.deepEqual(whole('第一步准备好素材\n第二步，导入到工作台'), [
    '第一步准备好素材',
    '第二步，导入到工作台',
  ])
  assert.deepEqual(whole('先说第一件事，\n然后第二件'), [
    '先说第一件事，',
    '然后第二件',
  ])
  // With a sentence end, only the comma and the sentence end are compared.
  assert.deepEqual(whole('第一行\n第二行说完，还有。'), [
    '第一行\n第二行说完，',
    '还有。',
  ])
})

test('streaming waits for the comma, then cuts there', () => {
  const splitter = new SpeechSegmenter('msg')
  assert.deepEqual(splitter.push('其实我觉得'), [])
  assert.deepEqual(
    [...splitter.push('，还行'), ...splitter.end()].map((item) => item.text),
    ['其实我觉得，', '还行'],
  )
})

test('a long first segment still ends at an early comma', () => {
  const tail = '这'.repeat(130)
  const segments = whole(`其实我觉得，${tail}。`)
  assert.equal(segments[0], '其实我觉得，')
  assert.equal(segments.join(''), `其实我觉得，${tail}。`)
})

test('later segments keep the sentence-only cuts', () => {
  const splitter = new SpeechSegmenter('msg')
  const first = splitter.push('我先看看。')
  assert.equal(first[0]?.sequence, 1)
  assert.deepEqual(splitter.push('然后我想想，'), [])
})
