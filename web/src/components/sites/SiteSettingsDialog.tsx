import { useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ArrowSquareOut, Plus, Trash } from '@phosphor-icons/react'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Skeleton } from '@/components/ui/Skeleton'
import { useToast } from '@/components/ui/Toast'
import { ErrorState } from '@/components/ErrorState'
import { sitesApi, siteKeys } from '@/api/sites'
import { localizedErrorMessage } from '@/lib/errorMessages'
import { compactSocketOpts, isValidBindAddr, isValidPort } from '@/lib/portSites'
import { useCanWrite } from '@/hooks'
import { AdvancedSocketFields } from './AdvancedSocketFields'
import type { Site, SitePort, SitePortInput, SocketOpts, UpdateSiteRequest } from '@/api/types'

interface PortDraft {
  key: string
  id?: string
  listen_addr: string
  listen_port: string
  protocol: 'http' | 'https'
  socket_opts: SocketOpts
}

interface DialogErrors {
  name?: string
  ports?: string
  top?: string
}

function initialPorts(site: Site): PortDraft[] {
  const ports: SitePort[] = Array.isArray(site.ports) ? site.ports : []
  if (ports.length > 0) {
    return ports.map((port, index) => ({
      key: port.id || `port-${index}`,
      id: port.id || undefined,
      listen_addr: port.listen_addr || '0.0.0.0',
      listen_port:
        port.listen_port !== undefined && port.listen_port !== null
          ? String(port.listen_port)
          : '',
      protocol: port.protocol === 'https' ? 'https' : 'http',
      socket_opts: port.socket_opts ?? {},
    }))
  }
  if (site.listen_port !== undefined && site.listen_port !== null) {
    return [
      {
        key: 'legacy',
        listen_addr: site.listen_addr || '0.0.0.0',
        listen_port: String(site.listen_port),
        protocol: site.protocol === 'https' ? 'https' : 'http',
        socket_opts: site.socket_opts ?? {},
      },
    ]
  }
  return [
    {
      key: 'initial',
      listen_addr: '0.0.0.0',
      listen_port: '',
      protocol: 'http',
      socket_opts: {},
    },
  ]
}

/**
 * Site settings dialog opened from the site tree. Loads the latest site detail
 * (including `ports`) and edits name, status and the full port list. System
 * sites keep their ports read-only and only submit name/status.
 */
export function SiteSettingsDialog({
  open,
  siteId,
  onClose,
  onSaved,
}: {
  open: boolean
  siteId: string
  onClose: () => void
  onSaved: () => void
}) {
  if (!open || !siteId) return null
  return <SiteSettingsDialogInner siteId={siteId} onClose={onClose} onSaved={onSaved} />
}

function SiteSettingsDialogInner({
  siteId,
  onClose,
  onSaved,
}: {
  siteId: string
  onClose: () => void
  onSaved: () => void
}) {
  const { t } = useTranslation()
  const detail = useQuery({
    queryKey: siteKeys.detail(siteId),
    queryFn: () => sitesApi.get(siteId),
  })

  if (detail.isPending) {
    return (
      <Dialog
        open
        onClose={onClose}
        title={t('pages.siteTree.siteSettingsTitle')}
        description={t('pages.siteTree.siteSettingsDescription')}
        size="lg"
        footer={
          <Button variant="ghost" onClick={onClose}>
            {t('common.close')}
          </Button>
        }
      >
        <div className="flex flex-col gap-3">
          <Skeleton className="h-9 w-full rounded-md" />
          <Skeleton className="h-9 w-40 rounded-md" />
          <Skeleton className="h-24 w-full rounded-md" />
        </div>
      </Dialog>
    )
  }

  if (detail.isError || !detail.data) {
    return (
      <Dialog
        open
        onClose={onClose}
        title={t('pages.siteTree.siteSettingsTitle')}
        description={t('pages.siteTree.siteSettingsDescription')}
        size="lg"
        footer={
          <Button variant="ghost" onClick={onClose}>
            {t('common.close')}
          </Button>
        }
      >
        <ErrorState
          error={detail.error}
          title={t('pages.siteTree.siteDetailLoadFailed')}
          onRetry={() => detail.refetch()}
          retrying={detail.isFetching}
        />
      </Dialog>
    )
  }

  return (
    <SiteSettingsForm
      key={detail.data.site.id}
      site={detail.data.site}
      siteId={siteId}
      onClose={onClose}
      onSaved={onSaved}
    />
  )
}

function SiteSettingsForm({
  site,
  siteId,
  onClose,
  onSaved,
}: {
  site: Site
  siteId: string
  onClose: () => void
  onSaved: () => void
}) {
  const { t } = useTranslation()
  const toast = useToast()
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const canWrite = useCanWrite()
  const nextKey = useRef(0)

  const [name, setName] = useState(site.name ?? '')
  const [status, setStatus] = useState<'active' | 'paused'>(
    site.status === 'paused' ? 'paused' : 'active',
  )
  const [ports, setPorts] = useState<PortDraft[]>(() => initialPorts(site))
  const [errors, setErrors] = useState<DialogErrors>({})

  const isSystem = Boolean(site.is_system)
  const portsReadOnly = isSystem || !canWrite

  const updatePort = (key: string, patch: Partial<PortDraft>) => {
    setPorts((prev) => prev.map((port) => (port.key === key ? { ...port, ...patch } : port)))
  }

  const addPort = () => {
    nextKey.current += 1
    setPorts((prev) => [
      ...prev,
      {
        key: `new-${nextKey.current}`,
        listen_addr: '0.0.0.0',
        listen_port: '',
        protocol: 'http',
        socket_opts: {},
      },
    ])
  }

  const removePort = (key: string) => {
    setPorts((prev) => prev.filter((port) => port.key !== key))
  }

  const save = useMutation({
    mutationFn: (data: UpdateSiteRequest) => sitesApi.update(siteId, data),
    onSuccess: () => {
      toast.success(t('pages.siteTree.savedSite'), name.trim())
      void queryClient.invalidateQueries({ queryKey: siteKeys.all })
      onSaved()
      onClose()
    },
    onError: (err) => {
      setErrors((prev) => ({
        ...prev,
        top: localizedErrorMessage(err, t('pages.siteTree.saveSiteFailed')),
      }))
    },
    meta: { silentToast: true },
  })

  const submit = () => {
    const next: DialogErrors = {}
    const trimmedName = name.trim()
    if (!trimmedName) next.name = t('pages.siteTree.siteNameRequired')

    if (!isSystem) {
      if (ports.length === 0) {
        next.ports = t('pages.siteTree.portsRequired')
      } else {
        const seen = new Set<string>()
        let portMessage = ''
        for (const port of ports) {
          if (!isValidBindAddr(port.listen_addr)) {
            portMessage = t('pages.siteTree.bindAddrInvalid')
            break
          }
          if (!isValidPort(port.listen_port)) {
            portMessage = t('pages.siteTree.portInvalid')
            break
          }
          const key = `${port.listen_addr.trim()}:${port.listen_port.trim()}`
          if (seen.has(key)) {
            portMessage = t('pages.siteTree.portDuplicate')
            break
          }
          seen.add(key)
        }
        if (portMessage) next.ports = portMessage
      }
    }

    setErrors(next)
    if (Object.values(next).some(Boolean)) return

    const payload: UpdateSiteRequest = {
      name: trimmedName,
      status,
    }
    if (!isSystem) {
      payload.ports = ports.map((port): SitePortInput => {
        const row: SitePortInput = {
          listen_addr: port.listen_addr.trim(),
          listen_port: Number(port.listen_port.trim()),
          protocol: port.protocol,
          socket_opts: compactSocketOpts(port.socket_opts),
        }
        if (port.id) row.id = port.id
        return row
      })
    }
    save.mutate(payload)
  }

  const close = () => {
    if (save.isPending) return
    onClose()
  }

  const openFullSettings = () => {
    onClose()
    navigate(`/sites/${siteId}/settings`)
  }

  return (
    <Dialog
      open
      onClose={close}
      title={t('pages.siteTree.siteSettingsTitle')}
      description={t('pages.siteTree.siteSettingsDescription')}
      size="lg"
      footer={
        <div className="flex w-full flex-wrap items-center justify-between gap-2">
          <Button
            variant="ghost"
            size="sm"
            icon={<ArrowSquareOut weight="duotone" className="h-4 w-4" />}
            onClick={openFullSettings}
          >
            {t('pages.siteTree.openFullSiteSettings')}
          </Button>
          <div className="flex items-center gap-2">
            <Button variant="ghost" onClick={close} disabled={save.isPending}>
              {t('common.cancel')}
            </Button>
            {canWrite && (
              <Button variant="primary" onClick={submit} loading={save.isPending}>
                {t('common.save')}
              </Button>
            )}
          </div>
        </div>
      }
    >
      <div className="flex flex-col gap-4">
        {errors.top && (
          <p
            role="alert"
            className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
          >
            {errors.top}
          </p>
        )}

        <div className="grid gap-3 sm:grid-cols-[1fr_160px]">
          <Input
            label={t('pages.siteTree.siteName')}
            value={name}
            disabled={!canWrite}
            error={errors.name}
            required
            autoFocus
            onChange={(e) => setName(e.target.value)}
          />
          <Select
            label={t('pages.siteTree.statusLabel')}
            value={status}
            disabled={!canWrite}
            options={[
              { value: 'active', label: t('status.active') },
              { value: 'paused', label: t('status.paused') },
            ]}
            onChange={(e) => setStatus(e.target.value === 'paused' ? 'paused' : 'active')}
          />
        </div>

        <div className="flex items-center justify-between gap-2">
          <div>
            <p className="text-[13px] font-medium text-fg">{t('pages.siteTree.portsTitle')}</p>
            <p className="mt-0.5 text-xs leading-relaxed text-fg-subtle">
              {t('pages.siteTree.portsHint')}
            </p>
          </div>
          {!portsReadOnly && (
            <Button
              size="sm"
              variant="secondary"
              icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
              onClick={addPort}
            >
              {t('pages.siteTree.addPort')}
            </Button>
          )}
        </div>

        {isSystem && (
          <p className="rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
            {t('pages.siteTree.systemPortsReadonly')}
          </p>
        )}

        {errors.ports && (
          <p
            role="alert"
            className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
          >
            {errors.ports}
          </p>
        )}

        <div className="flex flex-col gap-3">
          {ports.map((port, index) => (
            <div
              key={port.key}
              className="flex flex-col gap-3 rounded-md border border-line bg-recessed/20 p-3"
            >
              <div className="grid items-end gap-3 sm:grid-cols-[1fr_140px_170px_auto]">
                <Input
                  label={t('pages.siteTree.bindAddr')}
                  value={port.listen_addr}
                  placeholder="0.0.0.0"
                  disabled={portsReadOnly}
                  onChange={(e) => updatePort(port.key, { listen_addr: e.target.value })}
                />
                <Input
                  label={t('pages.siteTree.port')}
                  type="number"
                  min={1}
                  max={65535}
                  value={port.listen_port}
                  placeholder="8080"
                  disabled={portsReadOnly}
                  onChange={(e) => updatePort(port.key, { listen_port: e.target.value })}
                />
                <div className="flex flex-col gap-1.5">
                  <span className="text-[13px] font-medium text-fg-subtle">
                    {t('pages.siteTree.protocol')}
                  </span>
                  <div
                    role="radiogroup"
                    aria-label={`${t('pages.siteTree.protocol')} ${index + 1}`}
                    className="flex h-9 items-center gap-4"
                  >
                    <label className="flex items-center gap-1.5 text-sm text-fg">
                      <input
                        type="radio"
                        name={`site-port-protocol-${port.key}`}
                        className="accent-brand"
                        checked={port.protocol === 'http'}
                        disabled={portsReadOnly}
                        onChange={() => updatePort(port.key, { protocol: 'http' })}
                      />
                      {t('pages.siteTree.protocolHttp')}
                    </label>
                    <label className="flex items-center gap-1.5 text-sm text-fg">
                      <input
                        type="radio"
                        name={`site-port-protocol-${port.key}`}
                        className="accent-brand"
                        checked={port.protocol === 'https'}
                        disabled={portsReadOnly}
                        onChange={() => updatePort(port.key, { protocol: 'https' })}
                      />
                      {t('pages.siteTree.protocolHttps')}
                    </label>
                  </div>
                </div>
                {!portsReadOnly && (
                  <Button
                    size="icon"
                    variant="ghost"
                    aria-label={`${t('pages.siteTree.removePort')} ${port.listen_addr}:${port.listen_port}`}
                    className="hover:text-fg-danger"
                    disabled={ports.length <= 1}
                    onClick={() => removePort(port.key)}
                    icon={<Trash weight="duotone" className="h-4 w-4" />}
                  />
                )}
              </div>
              <details className="rounded-md border border-line bg-elevated/60 px-3 py-2">
                <summary className="cursor-pointer select-none text-[13px] font-medium text-fg">
                  {t('pages.siteTree.advancedSocket')}
                </summary>
                <div className="mt-3">
                  <AdvancedSocketFields
                    value={port.socket_opts}
                    bindAddr={port.listen_addr}
                    disabled={portsReadOnly}
                    onChange={(next) => updatePort(port.key, { socket_opts: next })}
                  />
                </div>
              </details>
            </div>
          ))}
        </div>
      </div>
    </Dialog>
  )
}

export default SiteSettingsDialog
