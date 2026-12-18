import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMutation } from '@tanstack/react-query'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { useToast } from '@/components/ui/Toast'
import { sitesApi } from '@/api/sites'
import { ApiError } from '@/api/client'
import { localizedErrorMessage } from '@/lib/errorMessages'
import {
  compactSocketOpts,
  isValidBindAddr,
  isValidPort,
  listenerLabel,
  normalizeSocketOpts,
} from '@/lib/portSites'
import type { CreateSiteRequest, Site, SocketOpts, UnmatchedAction } from '@/api/types'
import { SocketOptionsFields } from './SocketOptionsFields'

interface PortFormErrors {
  name?: string
  listenAddr?: string
  listenPort?: string
  top?: string
}

function conflictSiteName(err: unknown): string | null {
  if (!(err instanceof ApiError)) return null
  const details = err.details
  if (details && typeof details === 'object') {
    const name = (details as Record<string, unknown>).conflict_site_name
    if (typeof name === 'string' && name.trim()) return name
  }
  return null
}

/** 「新增端口」 dialog — creates a port site with listener, unmatched action and socket opts. */
export function PortSiteDialog({
  open,
  onClose,
  onCreated,
}: {
  open: boolean
  onClose: () => void
  onCreated: (site: Site) => void
}) {
  const { t } = useTranslation()
  const toast = useToast()
  const [name, setName] = useState('')
  const [listenAddr, setListenAddr] = useState('0.0.0.0')
  const [listenPort, setListenPort] = useState('')
  const [protocol, setProtocol] = useState<'http' | 'https'>('http')
  const [unmatchedAction, setUnmatchedAction] = useState<UnmatchedAction>('not_found')
  const [socket, setSocket] = useState<Required<SocketOpts>>(() => normalizeSocketOpts({}))
  const [errors, setErrors] = useState<PortFormErrors>({})

  const reset = () => {
    setName('')
    setListenAddr('0.0.0.0')
    setListenPort('')
    setProtocol('http')
    setUnmatchedAction('not_found')
    setSocket(normalizeSocketOpts({}))
    setErrors({})
  }

  const close = () => {
    if (create.isPending) return
    reset()
    onClose()
  }

  const create = useMutation({
    mutationFn: (data: CreateSiteRequest) => sitesApi.create(data),
    onSuccess: (site) => {
      toast.success(t('pages.portSites.created'), listenerLabel(site))
      reset()
      onClose()
      onCreated(site)
    },
    onError: (err) => {
      const code = err instanceof ApiError ? err.code : ''
      if (code === 'site.listener_conflict' || code === 'conflict') {
        const conflictName = conflictSiteName(err)
        setErrors((e) => ({
          ...e,
          top: conflictName
            ? t('errors.listenerConflictNamed', { name: conflictName })
            : localizedErrorMessage(err, t('errors.listenerConflict')),
        }))
        return
      }
      setErrors((e) => ({ ...e, top: localizedErrorMessage(err) }))
    },
    meta: { silentToast: true },
  })

  const submit = () => {
    const next: PortFormErrors = {}
    const trimmedName = name.trim()
    if (!trimmedName) next.name = t('pages.sites.nameRequired')
    if (!isValidBindAddr(listenAddr)) next.listenAddr = t('pages.portSites.listenAddrInvalid')
    if (!isValidPort(listenPort)) next.listenPort = t('pages.portSites.listenPortInvalid')
    setErrors(next)
    if (Object.values(next).some(Boolean)) return

    const payload: CreateSiteRequest = {
      name: trimmedName,
      listen_addr: listenAddr.trim(),
      listen_port: Number(listenPort.trim()),
      protocol,
      target_tags: [],
      status: 'active',
      unmatched_action: unmatchedAction,
      custom_response: {},
      static_site: {},
      socket_opts: compactSocketOpts(socket),
      ip_acl_default: 'allow',
    }
    create.mutate(payload)
  }

  return (
    <Dialog
      open={open}
      onClose={create.isPending ? () => undefined : close}
      title={t('pages.portSites.addPort')}
      description={t('pages.portSites.createDescription')}
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={create.isPending}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" onClick={submit} loading={create.isPending}>
            {t('common.create')}
          </Button>
        </>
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
        <Input
          label={t('common.name')}
          value={name}
          placeholder={t('pages.portSites.namePlaceholder')}
          onChange={(e) => setName(e.target.value)}
          error={errors.name}
          autoFocus
          required
        />
        <div className="grid gap-3 sm:grid-cols-[1fr_140px_130px]">
          <Input
            label={t('pages.portSites.listenAddr')}
            value={listenAddr}
            placeholder="0.0.0.0"
            hint={t('pages.portSites.listenAddrHint')}
            onChange={(e) => setListenAddr(e.target.value)}
            error={errors.listenAddr}
            required
          />
          <Input
            label={t('pages.portSites.listenPort')}
            type="number"
            min={1}
            max={65535}
            value={listenPort}
            placeholder="8080"
            hint={
              listenPort && isValidPort(listenPort) && Number(listenPort) < 1024
                ? t('pages.portSites.privilegedPortHint')
                : undefined
            }
            onChange={(e) => setListenPort(e.target.value)}
            error={errors.listenPort}
            required
          />
          <Select
            label={t('pages.portSites.protocol')}
            value={protocol}
            options={[
              { value: 'http', label: t('pages.portSites.protocolHttp') },
              { value: 'https', label: t('pages.portSites.protocolHttps') },
            ]}
            onChange={(e) => setProtocol(e.target.value === 'https' ? 'https' : 'http')}
          />
        </div>
        <Select
          label={t('pages.portSites.unmatchedAction')}
          value={unmatchedAction}
          hint={t('pages.portSites.unmatchedActionHint')}
          options={[
            { value: 'not_found', label: t('pages.portSites.unmatched.notFound') },
            { value: 'custom_response', label: t('pages.portSites.unmatched.customResponse') },
            { value: 'drop', label: t('pages.portSites.unmatched.drop') },
          ]}
          onChange={(e) => {
            const value = e.target.value
            setUnmatchedAction(
              value === 'custom_response' || value === 'drop' ? value : 'not_found',
            )
          }}
        />
        <details className="rounded-md border border-line bg-recessed/40 px-3 py-2">
          <summary className="cursor-pointer select-none text-[13px] font-medium text-fg">
            {t('pages.portSites.advancedSocket')}
          </summary>
          <div className="mt-3">
            <SocketOptionsFields
              value={socket}
              onChange={(next) => setSocket(normalizeSocketOpts(next))}
            />
          </div>
        </details>
      </div>
    </Dialog>
  )
}
