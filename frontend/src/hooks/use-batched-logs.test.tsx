import { renderHook, act, waitFor } from '@testing-library/react'
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { useBatchedLogs } from './use-batched-logs'
import axios from 'axios'

vi.mock('axios')
const mockedAxios = axios as unknown as { get: ReturnType<typeof vi.fn> }

class FakeEventSource {
    static CLOSED = 2
    static all: FakeEventSource[] = []
    static get last() {
        return FakeEventSource.all[FakeEventSource.all.length - 1]
    }

    readyState = 1
    onmessage: ((event: { data: string; lastEventId: string }) => void) | null = null
    onerror: (() => void) | null = null
    private onDone = () => { }
    url: string

    constructor(url: string) {
        this.url = url
        FakeEventSource.all.push(this)
    }
    addEventListener(_type: 'done', listener: () => void) {
        this.onDone = listener
    }
    close() {
        this.readyState = FakeEventSource.CLOSED
    }

    send(data: string, offset: number) {
        act(() => this.onmessage?.({ data, lastEventId: String(offset) }))
    }
    done() {
        act(() => this.onDone())
    }
    /** An error response: the browser closes the connection and does not try again. */
    fail() {
        this.close()
        act(() => this.onerror?.())
    }
}

// A log on the server with lines "Line 0" to "Line <total - 1>"
let total: number
const numbered = (from: number, to: number) =>
    Array.from({ length: to - from }, (_, i) => `Line ${from + i}`)

beforeEach(() => {
    vi.stubGlobal('EventSource', FakeEventSource)
    FakeEventSource.all = []
    mockedAxios.get.mockReset()
    mockedAxios.get.mockImplementation(async (_url: string, { params }) => {
        const from = params.tail ? Math.max(0, total - params.limit) : params.from_line
        const to = Math.min(total, from + params.limit)
        return { data: { lines: numbered(from, to), from_line: from, end_offset: total * 10 } }
    })
})

afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
})

async function renderLogs(isRunning = true) {
    const hook = renderHook(
        ({ isRunning }) => useBatchedLogs('job-1', isRunning),
        { initialProps: { isRunning } }
    )
    await waitFor(() => expect(FakeEventSource.all.length).toBe(1))
    return hook
}

describe('useBatchedLogs', () => {
    it('loads the tail and then every earlier line exactly once', async () => {
        total = 450
        const { result } = await renderLogs(false)
        expect(result.current.lines).toEqual(numbered(250, 450))

        // Two scroll events before the first answer must not add lines twice
        await act(() => Promise.all([result.current.loadMoreAbove(), result.current.loadMoreAbove()]))
        expect(result.current.lines).toEqual(numbered(50, 450))

        await act(() => result.current.loadMoreAbove())
        expect(result.current.lines).toEqual(numbered(0, 450))
        expect(result.current.firstLine).toBe(0)

        const calls = mockedAxios.get.mock.calls.length
        await act(() => result.current.loadMoreAbove())
        expect(mockedAxios.get.mock.calls.length).toBe(calls)
    })

    it('streams from where the loaded lines end', async () => {
        total = 3
        const { result } = await renderLogs()
        expect(FakeEventSource.last.url).toContain('/jobs/job-1/logs?from=30')

        FakeEventSource.last.send('Line 3\nLine 4', 50)
        expect(result.current.lines).toEqual(numbered(0, 5))
    })

    it('keeps streaming after the job ended, until the server is done', async () => {
        total = 1
        const { result, rerender } = await renderLogs()
        const source = FakeEventSource.last

        rerender({ isRunning: false })
        expect(source.readyState).toBe(1)
        source.send('error: build failed', 40)
        expect(result.current.lines).toEqual(['Line 0', 'error: build failed'])

        source.done()
        expect(source.readyState).toBe(FakeEventSource.CLOSED)
        expect(FakeEventSource.all.length).toBe(1)
    })

    it('reconnects after an error response, from the last line it received', async () => {
        total = 1
        const { unmount } = await renderLogs()
        vi.useFakeTimers()
        FakeEventSource.last.send('Line 1', 20)

        FakeEventSource.last.fail()
        act(() => { vi.advanceTimersByTime(3000) })
        expect(FakeEventSource.all.length).toBe(2)
        expect(FakeEventSource.last.url).toContain('from=20')

        FakeEventSource.last.fail()
        unmount()
        act(() => { vi.advanceTimersByTime(60_000) })
        expect(FakeEventSource.all.length).toBe(2)
    })

    it('tries again when the first load fails', async () => {
        total = 2
        vi.useFakeTimers()
        vi.spyOn(console, 'error').mockImplementation(() => { })
        mockedAxios.get.mockRejectedValueOnce(new Error('502'))
        const { result } = renderHook(() => useBatchedLogs('job-1', true))
        await act(() => vi.advanceTimersByTimeAsync(2000))
        expect(result.current.lines).toEqual([])
        await act(() => vi.advanceTimersByTimeAsync(1000))
        expect(result.current.lines).toEqual(numbered(0, 2))
        expect(FakeEventSource.all.length).toBe(1)
    })

    it('leaves a dropped connection to the browser', async () => {
        total = 1
        await renderLogs()
        vi.useFakeTimers()
        FakeEventSource.last.readyState = 0
        act(() => FakeEventSource.last.onerror?.())
        act(() => { vi.advanceTimersByTime(60_000) })
        expect(FakeEventSource.all.length).toBe(1)
        expect(FakeEventSource.last.readyState).toBe(0)
    })

    it('loads the new log when a job is restarted', async () => {
        total = 300
        const { result, rerender } = await renderLogs(false)
        total = 2
        rerender({ isRunning: true })
        await waitFor(() => expect(result.current.lines).toEqual(numbered(0, 2)))
        expect(result.current.firstLine).toBe(0)
    })
})
