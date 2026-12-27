import { createFileRoute } from '@tanstack/react-router'
import { useQuery, useMutation } from '@tanstack/react-query'
import axios from 'axios'
import { Terminal } from '../../components/ui/terminal'
import { Button } from '../../components/ui/button'
import { Badge } from '../../components/ui/badge'
import { Card, CardHeader, CardTitle, CardContent } from '../../components/ui/card'
import { Loader2, XCircle, RotateCcw } from 'lucide-react'
import { API_BASE_URL } from '../../lib/config'
import { useBatchedLogs } from '../../hooks/use-batched-logs'
import type { Job } from '../../lib/types'

export const Route = createFileRoute('/jobs/$id')({
  component: JobDetails,
})

function JobDetails() {
  const { id } = Route.useParams()

  const { data: job, isLoading, refetch } = useQuery({
    queryKey: ['job', id],
    queryFn: async () => {
      const res = await axios.get<Job>(`${API_BASE_URL}/jobs/${id}`)
      return res.data
    },
    refetchInterval: (query) => {
      const status = query.state.data?.status
      return (status === 'Completed' || status === 'Failed') ? false : 1000
    }
  })

  const isRunning = job?.status === 'Running' || job?.status === 'Queued'

  const { lines, firstLine, isLoading: isLoadingLogs, loadMoreAbove } = useBatchedLogs(
    id,
    isRunning
  )
  const hasMore = firstLine > 0

  const cancelMutation = useMutation({
    mutationFn: async () => {
      await axios.post(`${API_BASE_URL}/jobs/${id}/cancel`)
    },
    onSuccess: () => {
      refetch()
    }
  })

  const restartMutation = useMutation({
    mutationFn: async () => {
      await axios.post(`${API_BASE_URL}/jobs/${id}/restart`)
    },
    onSuccess: () => {
      refetch()
    }
  })

  if (isLoading) return <div className="flex justify-center p-8"><Loader2 className="animate-spin" /></div>
  if (!job) return <div>Job not found</div>

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="p-4 sm:p-6 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-4">
          <div className="space-y-1">
            <CardTitle className="text-xl break-all">Job {id.slice(0, 8)}</CardTitle>
            <div className="text-sm text-muted-foreground break-all">{job.flake_ref || "Local Flake"}</div>
            <Badge variant="outline">{job.target_type === 'HomeManager' ? 'Home Manager' : 'NixOS'}</Badge>
          </div>
          <div className="flex items-center gap-4 flex-wrap">
            {job.status === 'Failed' && (
              <Button
                variant="outline"
                size="sm"
                onClick={() => restartMutation.mutate()}
                disabled={restartMutation.isPending}
                className="w-full sm:w-auto"
              >
                {restartMutation.isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4 mr-2" />}
                Restart
              </Button>
            )}
            {isRunning && (
              <Button
                variant="destructive"
                size="sm"
                onClick={() => cancelMutation.mutate()}
                disabled={cancelMutation.isPending}
                className="w-full sm:w-auto"
              >
                {cancelMutation.isPending ? <Loader2 className="h-4 w-4 animate-spin" /> : <XCircle className="h-4 w-4 mr-2" />}
                Cancel
              </Button>
            )}
            <Badge variant={job.status === 'Completed' ? 'success' : job.status === 'Running' ? 'default' : job.status === 'Queued' ? 'secondary' : 'destructive'}>
              {typeof job.status === 'string' ? job.status : 'Failed'}
            </Badge>
          </div>
        </CardHeader>
        <CardContent className="p-4 sm:p-6 pt-0 sm:pt-0">
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 text-sm">
            <div className="col-span-1 sm:col-span-2">
              <span className="font-medium block mb-2">{job.target_type === 'HomeManager' ? 'Home Manager configs' : 'Hosts'}:</span>
              <div className="flex flex-wrap gap-2">
                {job.hosts.map((host: string) => {
                  const isCompleted = job.results && job.results[host];
                  const isBuilding = job.current_host === host;

                  let variant: "default" | "secondary" | "destructive" | "outline" | "success" | "warning" = 'secondary';
                  if (isCompleted) variant = 'success';
                  else if (isBuilding) variant = 'default';

                  return (
                    <Badge
                      key={host}
                      variant={variant}
                      className={isBuilding ? "animate-pulse" : ""}
                    >
                      {host}
                      {isBuilding && <Loader2 className="ml-2 h-3 w-3 animate-spin" />}
                    </Badge>
                  );
                })}
              </div>
            </div>
            <div>
              <span className="font-medium">Started:</span> {new Date(job.created_at).toLocaleString()}
            </div>
          </div>
        </CardContent>
      </Card>

      <div className="space-y-2">
        <div className="text-sm text-muted-foreground">
          {lines.length > 0 && (
            <span>
              Showing {lines.length} of {firstLine + lines.length} log lines
              {hasMore && ' (scroll up to load more)'}
            </span>
          )}
        </div>
        <Terminal
          lines={lines}
          firstLine={firstLine}
          className="h-[600px]"
          isLoading={isLoadingLogs}
          hasMore={hasMore}
          onScrollTop={loadMoreAbove}
        />
      </div>
    </div>
  )
}
