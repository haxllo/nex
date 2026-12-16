import { describe, expect, it } from 'vitest'
import { existsSync } from 'node:fs'

describe('scaffold', () => {
  it('has native runtime entry points and bundled fonts', () => {
    expect(existsSync('apps/ui/src/main.rs')).toBe(true)
    expect(existsSync('apps/indexer/src/main.rs')).toBe(true)
    expect(existsSync('apps/core/src/overlay/mod.rs')).toBe(true)
    for (const face of ['Regular', 'Medium', 'SemiBold', 'Bold']) {
      expect(existsSync(`apps/assets/fonts/DM-Sans/DMSans-${face}.ttf`)).toBe(true)
    }
    expect(existsSync('apps/assets/fonts/DM-Sans/OFL.txt')).toBe(true)
  })
})
