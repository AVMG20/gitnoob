// @vitest-environment happy-dom
import { describe, expect, it, beforeEach } from 'vitest'
import { usePanes } from '~/composables/usePanes'

describe('the edge between Unstaged and Staged', () => {
  beforeEach(() => usePanes().reset('staged'))

  it('starts from the Staged list as drawn, grows as it is dragged up, and resets to an even share', () => {
    const { layout, start, reset } = usePanes()
    expect(layout.staged).toBe(0)
    const handle = document.createElement('div')
    const pane = document.createElement('div')
    document.body.append(handle, pane)
    pane.getBoundingClientRect = () => ({ height: 300 }) as DOMRect

    const down = new PointerEvent('pointerdown', { clientY: 500 })
    Object.defineProperty(down, 'currentTarget', { value: handle })
    start(down, 'staged')
    window.dispatchEvent(new PointerEvent('pointermove', { clientY: 400 }))
    window.dispatchEvent(new PointerEvent('pointerup'))
    expect(layout.staged).toBe(400)

    // Never so small that the header is lost.
    start(Object.defineProperty(new PointerEvent('pointerdown', { clientY: 400 }), 'currentTarget', { value: handle }), 'staged')
    window.dispatchEvent(new PointerEvent('pointermove', { clientY: 2000 }))
    window.dispatchEvent(new PointerEvent('pointerup'))
    expect(layout.staged).toBe(46)

    reset('staged')
    expect(layout.staged).toBe(0)
    handle.remove()
    pane.remove()
  })
})
