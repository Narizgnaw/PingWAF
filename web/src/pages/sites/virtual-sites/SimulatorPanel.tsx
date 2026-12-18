import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMutation } from '@tanstack/react-query'
import { Play, MagnifyingGlass } from '@phosphor-icons/react'
import { Card, CardBody, CardHeader } from '@/components/ui/Card'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Textarea } from '@/components/ui/Textarea'
import { Badge } from '@/components/ui/Badge'
import { virtualSitesApi } from '@/api/virtualSites'
import { errorMessage } from '@/api/errors'
import { parseKeyValueLines } from '@/lib/portSites'
import type { RouteSimulateRequest, RouteSimulateResponse } from '@/api/types'

function traceText(item: unknown): string {
  if (typeof item === 'string') return item
  if (item && typeof item === 'object') {
    const rec = item as Record<string, unknown>
    for (const key of ['message', 'detail', 'reason', 'step', 'result', 'name']) {
      if (typeof rec[key] === 'string') return rec[key] as string
    }
    try {
      return JSON.stringify(item)
    } catch {
      return String(item)
    }
  }
  return String(item ?? '')
}

/**
 * Right-hand match simulator (contract §4.2 `POST /sites/{id}/route-simulate`).
 * Shows whether a request hits a virtual site, its route/pool, and the server's
 * step-by-step trace.
 */
export function SimulatorPanel({
  siteId,
  defaultHost,
}: {
  siteId: string
  defaultHost?: string
}) {
  const { t } = useTranslation()
  const [host, setHost] = useState(defaultHost ?? '')
  const [method, setMethod] = useState('GET')
  const [path, setPath] = useState('/')
  const [query, setQuery] = useState('')
  const [headersText, setHeadersText] = useState('')
  const [cookiesText, setCookiesText] = useState('')
  const [clientIp, setClientIp] = useState('')
  const [sni, setSni] = useState('')
  const [result, setResult] = useState<RouteSimulateResponse | null>(null)
  const [error, setError] = useState<string | null>(null)

  const simulate = useMutation({
    mutationFn: (data: RouteSimulateRequest) => virtualSitesApi.simulate(siteId, data),
    onSuccess: (response) => {
      setResult(response)
      setError(null)
    },
    onError: (err) => {
      setError(errorMessage(err))
      setResult(null)
    },
    meta: { silentToast: true },
  })

  const run = () => {
    const payload: RouteSimulateRequest = {
      host: host.trim() || undefined,
      method,
      path: path.trim() || '/',
      query: query.trim().replace(/^\?/, '') || undefined,
      headers: parseKeyValueLines(headersText),
      cookies: parseKeyValueLines(cookiesText),
      client_ip: clientIp.trim() || undefined,
      sni: sni.trim() || undefined,
    }
    simulate.mutate(payload)
  }

  const trace = Array.isArray(result?.trace) ? (result?.trace ?? []) : []
  const matched = result?.matched === true

  return (
    <Card>
      <CardHeader
        title={
          <span className="flex items-center gap-2">
            <MagnifyingGlass weight="duotone" className="h-4 w-4" />
            {t('pages.simulator.title')}
          </span>
        }
        description={t('pages.simulator.description')}
      />
      <CardBody className="flex flex-col gap-3">
        <div className="grid grid-cols-[1fr_100px] gap-2">
          <Input
            label="Host"
            value={host}
            className="pw-mono text-[13px]"
            placeholder="api.example.com"
            onChange={(e) => setHost(e.target.value)}
          />
          <Select
            label={t('pages.simulator.method')}
            value={method}
            options={['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((m) => ({
              value: m,
              label: m,
            }))}
            onChange={(e) => setMethod(e.target.value)}
          />
        </div>
        <Input
          label={t('pages.simulator.path')}
          value={path}
          className="pw-mono text-[13px]"
          placeholder="/api/v1/users"
          onChange={(e) => setPath(e.target.value)}
        />
        <Input
          label={t('pages.simulator.query')}
          value={query}
          className="pw-mono text-[13px]"
          placeholder="a=1&b=2"
          onChange={(e) => setQuery(e.target.value)}
        />
        <div className="grid grid-cols-2 gap-2">
          <Input
            label={t('pages.simulator.clientIp')}
            value={clientIp}
            className="pw-mono text-[13px]"
            placeholder="203.0.113.5"
            onChange={(e) => setClientIp(e.target.value)}
          />
          <Input
            label="SNI"
            value={sni}
            className="pw-mono text-[13px]"
            placeholder="api.example.com"
            onChange={(e) => setSni(e.target.value)}
          />
        </div>
        <Textarea
          label={t('pages.simulator.headers')}
          hint={t('pages.simulator.kvHint')}
          className="pw-mono text-[13px]"
          rows={2}
          value={headersText}
          placeholder={'X-Tenant: b\nAccept: application/json'}
          onChange={(e) => setHeadersText(e.target.value)}
        />
        <Textarea
          label={t('pages.simulator.cookies')}
          className="pw-mono text-[13px]"
          rows={2}
          value={cookiesText}
          placeholder="sid=abc123"
          onChange={(e) => setCookiesText(e.target.value)}
        />
        <Button
          variant="primary"
          loading={simulate.isPending}
          icon={<Play weight="fill" className="h-4 w-4" />}
          onClick={run}
        >
          {t('pages.simulator.run')}
        </Button>

        {error && (
          <p
            role="alert"
            className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-xs text-fg-danger"
          >
            {error}
          </p>
        )}

        {result && (
          <div className="flex flex-col gap-3 rounded-md border border-line bg-recessed/30 p-3">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={matched ? 'success' : 'warning'} dot>
                {matched ? t('pages.simulator.matched') : t('pages.simulator.unmatched')}
              </Badge>
              {result.virtual_site?.name && (
                <span className="text-[13px] font-medium text-fg-strong">
                  {result.virtual_site.name}
                </span>
              )}
              {result.virtual_site?.is_default && (
                <Badge tone="neutral" size="sm">
                  {t('pages.virtualSites.defaultBadge')}
                </Badge>
              )}
            </div>
            {result.route && (
              <p className="pw-mono text-xs text-fg">
                {t('pages.simulator.matchedRoute')}: {result.route.match_type} {result.route.path}
              </p>
            )}
            {result.pool && (
              <p className="text-xs text-fg-subtle">
                {t('pages.simulator.matchedPool')}:{' '}
                <span className="font-medium text-fg">{result.pool.name}</span>
              </p>
            )}
            {!matched && (result.reason || (result.trace ?? []).length > 0) && (
              <p className="text-xs text-fg-subtle">
                {result.reason || traceText(trace[trace.length - 1])}
              </p>
            )}
            {result.normalized && (
              <details className="text-xs text-fg-subtle">
                <summary className="cursor-pointer select-none">
                  {t('pages.simulator.normalized')}
                </summary>
                <pre className="pw-mono mt-1 overflow-x-auto rounded bg-recessed px-2 py-1.5 text-[11px] text-fg">
                  {JSON.stringify(result.normalized, null, 2)}
                </pre>
              </details>
            )}
            {trace.length > 0 && (
              <div className="flex flex-col gap-1">
                <p className="text-xs font-medium text-fg-subtle">{t('pages.simulator.trace')}</p>
                <ol className="flex flex-col gap-1">
                  {trace.map((item, index) => (
                    <li
                      key={index}
                      className="pw-mono flex gap-2 text-[11px] leading-relaxed text-fg-subtle"
                    >
                      <span className="shrink-0 text-fg-subtle/70">{index + 1}.</span>
                      <span className="break-all">{traceText(item)}</span>
                    </li>
                  ))}
                </ol>
              </div>
            )}
          </div>
        )}
      </CardBody>
    </Card>
  )
}
