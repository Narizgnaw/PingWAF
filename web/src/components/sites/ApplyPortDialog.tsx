import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useQueryClient } from '@tanstack/react-query'
import { CheckCircle, Warning } from '@phosphor-icons/react'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { sitesApi, siteKeys } from '@/api/sites'
import { errorMessage } from '@/api/errors'
import type { ApplyStatusResponse, SitePort } from '@/api/types'
import { portChipLabel } from '@/lib/portSites'
import { Badge } from '@/components/ui/Badge'
import { ListenerStateBadge } from './ListenerStateBadge'

type Phase = 'confirm' | 'applying' | 'synced' | 'failed'

const POLL_INTERVAL_MS = 1000
const MAX_POLLS = 30

/**
 * Zero-downtime port-change confirmation + apply progress (contract §4.4).
 *
 * Confirm copy: "端口变更将在约 1-3 秒内生效，现有连接不受影响". After confirm it
 * calls `POST /sites/{id}/apply` and polls `GET /sites/{id}/apply-status`,
 * surfacing per-agent errors on failure with a retry action.
 */
export function ApplyPortDialog({
  open,
  siteId,
  siteName,
  ports,
  onClose,
}: {
  open: boolean
  siteId: string | null
  siteName?: string
  /** Listening ports that will be applied; listed in full (addr:port + protocol). */
  ports?: SitePort[]
  onClose: () => void
}) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const [phase, setPhase] = useState<Phase>('confirm')
  const [status, setStatus] = useState<ApplyStatusResponse | null>(null)
  const [error, setError] = useState<string | null>(null)
  const aliveRef = useRef(false)

  useEffect(() => {
    aliveRef.current = open
    return () => {
      aliveRef.current = false
    }
  }, [open])

  const runApply = useCallback(async () => {
    if (!siteId) return
    setPhase('applying')
    setError(null)
    try {
      const ack = await sitesApi.apply(siteId)
      setStatus({ listener_state: ack.state || 'applying', generation: ack.generation ?? null })
      for (let i = 0; i < MAX_POLLS; i++) {
        await new Promise((resolve) => setTimeout(resolve, POLL_INTERVAL_MS))
        if (!aliveRef.current) return
        let next: ApplyStatusResponse
        try {
          next = await sitesApi.applyStatus(siteId)
        } catch (err) {
          // Older control planes do not expose apply-status; treat the ack as done.
          const message = errorMessage(err)
          if (/not found|404/i.test(message)) {
            setPhase('synced')
            return
          }
          throw err
        }
        if (!aliveRef.current) return
        setStatus(next)
        const state = next.listener_state
        if (state === 'synced' || state === 'unsupported') {
          setPhase('synced')
          void queryClient.invalidateQueries({ queryKey: siteKeys.all })
          return
        }
        if (state === 'failed') {
          const agentError = (next.agents ?? []).find((a) => a.error)?.error ?? null
          setError(next.error || agentError || t('pages.portSites.applyFailedUnknown'))
          setPhase('failed')
          void queryClient.invalidateQueries({ queryKey: siteKeys.all })
          return
        }
      }
      if (!aliveRef.current) return
      setError(t('pages.portSites.applyTimeout'))
      setPhase('failed')
    } catch (err) {
      if (!aliveRef.current) return
      setError(errorMessage(err))
      setPhase('failed')
    }
  }, [siteId, queryClient, t])

  const finish = () => {
    void queryClient.invalidateQueries({ queryKey: siteKeys.all })
    onClose()
  }

  const close = phase === 'applying' ? () => undefined : finish
  const pending = phase === 'confirm' || phase === 'applying'

  return (
    <Dialog
      open={open}
      onClose={close}
      dismissible={phase !== 'applying'}
      title={
        phase === 'confirm'
          ? t('pages.portSites.applyConfirmTitle')
          : phase === 'synced'
            ? t('pages.portSites.applyDoneTitle')
            : phase === 'failed'
              ? t('pages.portSites.applyFailedTitle')
              : t('pages.portSites.applyingTitle')
      }
      description={siteName}
      footer={
        phase === 'confirm' ? (
          <>
            <Button variant="ghost" onClick={finish}>
              {t('common.cancel')}
            </Button>
            <Button variant="primary" onClick={() => void runApply()}>
              {t('pages.portSites.applyNow')}
            </Button>
          </>
        ) : phase === 'applying' ? (
          <Button variant="secondary" disabled>
            {t('pages.portSites.applying')}
          </Button>
        ) : phase === 'failed' ? (
          <>
            <Button variant="ghost" onClick={finish}>
              {t('common.close')}
            </Button>
            <Button variant="primary" onClick={() => void runApply()}>
              {t('common.retry')}
            </Button>
          </>
        ) : (
          <Button variant="primary" onClick={finish}>
            {t('common.close')}
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-4">
        {ports && ports.length > 0 && (
          <div className="rounded-md border border-line bg-recessed/40 px-3 py-2">
            <p className="text-xs font-medium text-fg-subtle">
              {t('pages.portSites.applyPortsLabel')}
            </p>
            <ul className="mt-1.5 flex flex-wrap gap-1.5">
              {ports.map((port, index) => (
                <li key={port.id ?? index}>
                  <Badge
                    tone={port.protocol === 'https' ? 'info' : 'neutral'}
                    size="sm"
                    className="pw-mono"
                  >
                    {portChipLabel(port)}
                  </Badge>
                </li>
              ))}
            </ul>
          </div>
        )}
        {phase === 'confirm' && (
          <div className="flex items-start gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2.5 text-[13px] leading-relaxed text-fg">
            <Warning weight="duotone" className="mt-px h-4 w-4 shrink-0 text-fg-warning" />
            <p>{t('pages.portSites.applyConfirmBody')}</p>
          </div>
        )}
        {(phase === 'applying' || phase === 'synced' || phase === 'failed') && (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center gap-2 text-[13px]">
              <ListenerStateBadge
                state={status?.listener_state ?? (phase === 'synced' ? 'synced' : phase === 'failed' ? 'failed' : 'applying')}
              />
              {status?.generation && (
                <span className="pw-mono truncate text-xs text-fg-subtle" title={status.generation}>
                  {status.generation}
                </span>
              )}
              {phase === 'applying' && (
                <span className="inline-flex items-center gap-1.5 text-fg-subtle">
                  <span className="h-3.5 w-3.5 animate-spin-slow rounded-full border-2 border-brand border-t-transparent" />
                  {t('pages.portSites.applyingHint')}
                </span>
              )}
            </div>
            {phase === 'synced' && (
              <p className="flex items-center gap-2 text-[13px] text-fg-success">
                <CheckCircle weight="duotone" className="h-4 w-4" />
                {t('pages.portSites.applyDoneBody')}
              </p>
            )}
            {phase === 'failed' && (
              <p
                role="alert"
                className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
              >
                {error || t('pages.portSites.applyFailedUnknown')}
              </p>
            )}
            {(status?.agents ?? []).length > 0 && (
              <ul className="divide-y divide-line rounded-md border border-line bg-recessed/40 text-[13px]">
                {(status?.agents ?? []).map((agent, index) => (
                  <li key={agent.id ?? index} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                    <span className="pw-mono truncate text-fg">{agent.name || agent.id || `#${index + 1}`}</span>
                    <span className="flex items-center gap-2">
                      <span className="text-xs text-fg-subtle">{agent.state || ''}</span>
                      {agent.error && <span className="text-xs text-fg-danger">{agent.error}</span>}
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
        {pending && siteId && (
          <p className="text-xs text-fg-subtle">{t('pages.portSites.applyHint')}</p>
        )}
      </div>
    </Dialog>
  )
}
