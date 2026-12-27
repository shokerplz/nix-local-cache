import { createElement } from 'react'
import { render, fireEvent, cleanup } from '@testing-library/react'
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { Terminal } from './terminal'

const LINE_HEIGHT = 20
const HEIGHT = 100

// jsdom has no layout, so give every line a fixed height
beforeEach(() => {
    vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(HEIGHT)
    vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
        return this.childElementCount * LINE_HEIGHT
    })
})

afterEach(() => {
    cleanup()
    vi.restoreAllMocks()
})

function renderTerminal(from: number, to: number) {
    const element = (from: number, to: number) => createElement(Terminal, {
        lines: Array.from({ length: to - from }, (_, i) => `Line ${from + i}`),
        firstLine: from,
    })
    const { container, rerender } = render(element(from, to))
    const terminal = container.firstElementChild!
    return {
        terminal,
        show: (from: number, to: number) => rerender(element(from, to)),
        scrollTo: (top: number) => {
            terminal.scrollTop = top
            fireEvent.scroll(terminal)
        },
    }
}

describe('Terminal', () => {
    it('follows new lines while at the bottom', () => {
        const { terminal, show } = renderTerminal(0, 50)
        expect(terminal.scrollTop).toBe(50 * LINE_HEIGHT)
        show(0, 60)
        expect(terminal.scrollTop).toBe(60 * LINE_HEIGHT)
    })

    it('stays put when scrolled up, and follows again from the bottom', () => {
        const { terminal, show, scrollTo } = renderTerminal(0, 50)
        scrollTo(300)
        show(0, 60)
        expect(terminal.scrollTop).toBe(300)

        scrollTo(60 * LINE_HEIGHT - HEIGHT)
        show(0, 70)
        expect(terminal.scrollTop).toBe(70 * LINE_HEIGHT)
    })

    it('follows the new log of a restarted job', () => {
        const { terminal, show, scrollTo } = renderTerminal(0, 50)
        scrollTo(0)
        show(0, 1)
        show(0, 60)
        expect(terminal.scrollTop).toBe(60 * LINE_HEIGHT)
    })

    it('keeps the same lines in view when earlier lines are added', () => {
        const { terminal, show, scrollTo } = renderTerminal(200, 250)
        scrollTo(40)
        show(0, 250)
        expect(terminal.scrollTop).toBe(200 * LINE_HEIGHT + 40)
    })
})
