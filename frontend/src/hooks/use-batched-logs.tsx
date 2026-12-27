import { useState, useEffect, useRef, useCallback } from 'react'
import axios from 'axios'
import { API_BASE_URL } from '../lib/config'

interface LogRange {
    lines: string[]
    from_line: number
    end_offset: number
}

const BATCH_SIZE = 200
const RETRY_DELAY_MS = 3000

async function fetchRange(
    jobId: string,
    params: { tail?: boolean; from_line?: number; limit: number },
    signal: AbortSignal
) {
    const response = await axios.get<LogRange>(
        `${API_BASE_URL}/jobs/${jobId}/logs/range`,
        { params, signal }
    )
    return response.data
}

export function useBatchedLogs(jobId: string, isJobRunning: boolean) {
    // One unbroken block of lines, from line `firstLine` to the end of the log
    const [log, setLog] = useState<{ firstLine: number; lines: string[] }>({
        firstLine: 0,
        lines: [],
    })
    const [isLoading, setIsLoading] = useState(true)
    const sessionRef = useRef<AbortController | null>(null)

    // A job that starts running again has a new log, so count the starts to load it again
    const [run, setRun] = useState({ isJobRunning, starts: 0 })
    if (run.isJobRunning !== isJobRunning) {
        setRun({ isJobRunning, starts: run.starts + (isJobRunning ? 1 : 0) })
    }

    // Load the tail, then stream what comes after it. The server ends the stream with
    // `done`: the job status must not end it, or the last lines would be lost.
    useEffect(() => {
        const session = new AbortController()
        sessionRef.current = session
        let eventSource: EventSource | undefined
        let retryTimer: ReturnType<typeof setTimeout> | undefined
        let offset = 0

        const connect = () => {
            const source = new EventSource(`${API_BASE_URL}/jobs/${jobId}/logs?from=${offset}`)
            eventSource = source

            source.onmessage = (event) => {
                offset = Number(event.lastEventId)
                const added = event.data.split('\n')
                setLog(prev => ({ ...prev, lines: [...prev.lines, ...added] }))
            }

            source.addEventListener('done', () => source.close())

            // The browser reconnects after a dropped connection, but gives up on an error
            // response, such as a 502 from the proxy while the server restarts
            source.onerror = () => {
                if (source.readyState === EventSource.CLOSED) {
                    retryTimer = setTimeout(connect, RETRY_DELAY_MS)
                }
            }
        }

        const loadTail = () => fetchRange(jobId, { tail: true, limit: BATCH_SIZE }, session.signal)
            .then(range => {
                if (session.signal.aborted) return
                setLog({ firstLine: range.from_line, lines: range.lines })
                setIsLoading(false)
                offset = range.end_offset
                connect()
            })
            .catch(error => {
                if (session.signal.aborted) return
                console.error('Failed to load logs:', error)
                retryTimer = setTimeout(loadTail, RETRY_DELAY_MS)
            })
        loadTail()

        return () => {
            session.abort()
            clearTimeout(retryTimer)
            eventSource?.close()
        }
    }, [jobId, run.starts])

    // Load more when scrolling to top
    const { firstLine } = log
    const loadMoreAbove = useCallback(async () => {
        const signal = sessionRef.current?.signal
        if (!signal || isLoading || firstLine === 0) return

        const fromLine = Math.max(0, firstLine - BATCH_SIZE)
        setIsLoading(true)
        try {
            const range = await fetchRange(
                jobId,
                { from_line: fromLine, limit: firstLine - fromLine },
                signal
            )
            if (signal.aborted) return
            // Two scroll events can ask for the same lines; add them once
            setLog(prev => prev.firstLine === firstLine
                ? { firstLine: fromLine, lines: [...range.lines, ...prev.lines] }
                : prev)
        } catch (error) {
            if (!signal.aborted) console.error('Failed to load earlier logs:', error)
        }
        if (!signal.aborted) setIsLoading(false)
    }, [jobId, isLoading, firstLine])

    return {
        lines: log.lines,
        firstLine,
        isLoading,
        loadMoreAbove,
    }
}
