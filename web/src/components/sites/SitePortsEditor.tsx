import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Lock, Plus, Trash } from '@phosphor-icons/react'
import { Badge } from '@/components/ui/Badge'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { cn } from '@/lib/utils'
import {
  newSitePortDraft,
  normalizeSocketOpts,
  validateSitePortDrafts,
  type SitePortDraft,
} from '@/lib/portSites'
import { SocketOptionsFields } from './SocketOptionsFields'

const MAX_PORTS = 32

/**
 * Editor for a site's listening-port list (contract §2.2 / §3.2).
 *
 * Each row holds a bind address, port, a single protocol radio (`http` or
 * `https`) and an expandable per-port socket-options panel. Saved rows keep
 * their server `id` so `PUT /sites/{id}` updates them instead of re-creating;
 * new rows omit it. Supports read-only display for system sites.
 */
export function SitePortsEditor({
  value,
  onChange,
  readOnly = false,
  showErrors = false,
}: {
  value: SitePortDraft[]
  onChange: (rows: SitePortDraft[]) => void
  readOnly?: boolean
  /** Show every inline validation error (after a failed save attempt). */
  showErrors?: boolean
}) {
  const { t } = useTranslation()
  const baseId = useId()
  const [touched, setTouched] = useState<Set<string>>(() => new Set())
  const rowErrors = validateSitePortDrafts(value)

  const touch = (key: string, field: string) =>
    setTouched((prev) => {
      const next = new Set(prev)
      next.add(`${key}:${field}`)
      return next
    })

  const errorFor = (row: SitePortDraft, field: 'listen_addr' | 'listen_port') => {
    if (!showErrors && !touched.has(`${row.key}:${field}`)) return undefined
    const code = rowErrors[row.key]?.[field]
    return code ? t(code) : undefined
  }

  const update = (key: string, patch: Partial<SitePortDraft>) => {
    if (readOnly) return
    onChange(value.map((row) => (row.key === key ? { ...row, ...patch } : row)))
  }

  const remove = (key: string) => {
    if (readOnly || value.length <= 1) return
    onChange(value.filter((row) => row.key !== key))
  }

  const add = () => {
    if (readOnly || value.length >= MAX_PORTS) return
    onChange([...value, newSitePortDraft()])
  }

  return (
    <div className="flex flex-col gap-3">
      {readOnly && (
        <p className="flex items-center gap-1.5 rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
          <Lock weight="duotone" className="h-3.5 w-3.5 shrink-0" aria-hidden />
          {t('pages.portSites.portsReadOnlyHint')}
        </p>
      )}

      <div className="flex flex-col gap-2.5">
        {value.map((row, index) => {
          const protocolName = `${baseId}-protocol-${row.key}`
          const addrError = errorFor(row, 'listen_addr')
          const portError = errorFor(row, 'listen_port')
          return (
            <div
              key={row.key}
              data-port-id={row.id ?? undefined}
              className="flex flex-col gap-3 rounded-md border border-line bg-elevated/40 p-3"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="flex items-center gap-1.5 text-[13px] font-medium text-fg-subtle">
                  {t('pages.portSites.portRow', { index: index + 1 })}
                  {readOnly && (
                    <Lock
                      weight="duotone"
                      className="h-3.5 w-3.5 text-fg-subtle"
                      aria-hidden
                    />
                  )}
                  {row.applied === false && (
                    <Badge tone="warning" size="sm">
                      {t('pages.portSites.listenerState.pending')}
                    </Badge>
                  )}
                </span>
                <Button
                  size="icon"
                  variant="ghost"
                  className="hover:text-fg-danger"
                  aria-label={t('pages.portSites.removePort')}
                  title={
                    value.length <= 1
                      ? t('pages.portSites.keepOnePort')
                      : t('pages.portSites.removePort')
                  }
                  disabled={readOnly || value.length <= 1}
                  onClick={() => remove(row.key)}
                  icon={<Trash weight="duotone" className="h-4 w-4" />}
                />
              </div>

              <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_130px_minmax(170px,auto)]">
                <Input
                  label={t('pages.portSites.listenAddr')}
                  value={row.listen_addr}
                  placeholder="0.0.0.0"
                  disabled={readOnly}
                  error={addrError}
                  onChange={(e) => update(row.key, { listen_addr: e.target.value })}
                  onBlur={() => touch(row.key, 'listen_addr')}
                  required
                />
                <Input
                  label={t('pages.portSites.listenPort')}
                  type="number"
                  min={1}
                  max={65535}
                  value={row.listen_port}
                  placeholder="8080"
                  disabled={readOnly}
                  error={portError}
                  onChange={(e) => update(row.key, { listen_port: e.target.value })}
                  onBlur={() => touch(row.key, 'listen_port')}
                  required
                />
                <div className="flex flex-col gap-1.5">
                  <span className="text-[13px] font-medium text-fg-subtle">
                    {t('pages.portSites.protocol')}
                  </span>
                  <div
                    role="radiogroup"
                    aria-label={t('pages.portSites.protocol')}
                    className="flex h-9 flex-wrap items-center gap-2"
                  >
                    {(['http', 'https'] as const).map((protocol) => {
                      const checked = row.protocol === protocol
                      const label =
                        protocol === 'https'
                          ? t('pages.portSites.protocolHttps')
                          : t('pages.portSites.protocolHttp')
                      return (
                        <label
                          key={protocol}
                          className={cn(
                            'inline-flex h-9 cursor-pointer items-center gap-1.5 rounded-md border px-3 text-[13px] transition-colors',
                            checked
                              ? 'border-brand bg-brand-soft font-medium text-fg-strong'
                              : 'border-line bg-elevated text-fg-subtle',
                            readOnly && 'cursor-not-allowed opacity-60',
                          )}
                        >
                          <input
                            type="radio"
                            name={protocolName}
                            value={protocol}
                            checked={checked}
                            disabled={readOnly}
                            onChange={() => update(row.key, { protocol })}
                            className="accent-brand"
                          />
                          {label}
                        </label>
                      )
                    })}
                  </div>
                </div>
              </div>

              <details className="rounded-md border border-line bg-recessed/40 px-3 py-2">
                <summary className="cursor-pointer select-none text-xs font-medium text-fg-subtle">
                  {t('pages.portSites.advancedSocket')}
                </summary>
                <div className="mt-3">
                  <SocketOptionsFields
                    value={row.socket_opts}
                    listenAddr={row.listen_addr}
                    disabled={readOnly}
                    onChange={(next) =>
                      update(row.key, { socket_opts: normalizeSocketOpts(next) })
                    }
                  />
                </div>
              </details>
            </div>
          )
        })}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="secondary"
          icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
          disabled={readOnly || value.length >= MAX_PORTS}
          onClick={add}
        >
          {t('pages.portSites.addPortRow')}
        </Button>
        {value.length >= MAX_PORTS && (
          <span className="text-xs text-fg-subtle">{t('pages.portSites.maxPorts')}</span>
        )}
        {value.length <= 1 && !readOnly && (
          <span className="text-xs text-fg-subtle">{t('pages.portSites.keepOnePort')}</span>
        )}
      </div>
    </div>
  )
}
