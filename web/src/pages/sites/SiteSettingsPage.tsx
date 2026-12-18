import { useState } from 'react'
import { useParams } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Plus, X } from '@phosphor-icons/react'
import { PageHeader } from '@/components/PageHeader'
import { Card, CardBody, CardHeader } from '@/components/ui/Card'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Textarea } from '@/components/ui/Textarea'
import { Switch } from '@/components/ui/Switch'
import { Skeleton } from '@/components/ui/Skeleton'
import { ErrorState } from '@/components/ErrorState'
import { useToast } from '@/components/ui/Toast'
import { sitesApi, siteKeys } from '@/api/sites'
import { ApiError } from '@/api/client'
import { localizedErrorMessage } from '@/lib/errorMessages'
import { useCanWrite, useSiteDetail } from '@/hooks'
import {
  compactSocketOpts,
  isValidBindAddr,
  isValidPort,
  listenerLabel,
  normalizeCustomResponse,
  normalizeSocketOpts,
  normalizeStaticSite,
} from '@/lib/portSites'
import { SocketOptionsFields } from '@/components/sites/SocketOptionsFields'
import { ListenerStateBadge } from '@/components/sites/ListenerStateBadge'
import { ApplyPortDialog } from '@/components/sites/ApplyPortDialog'
import { SiteIpAclCard } from '@/components/sites/SiteIpAclCard'
import type {
  CustomResponseHeader,
  IpAclDefault,
  Site,
  SiteCustomResponse,
  SiteStaticSite,
  SocketOpts,
  UnmatchedAction,
  UpdateSiteRequest,
} from '@/api/types'

/**
 * 站点「设置」页签 — port-level settings (contract §2.1 / §6).
 *
 * Covers listen addr/port/protocol, unmatched action + custom response,
 * static page, port-level IP allow/deny rules + default policy, and advanced
 * socket parameters. Saving a listener-affecting change opens the confirm
 * dialog ("端口变更将在约 1-3 秒内生效，现有连接不受影响"), then applies and
 * polls the apply status.
 */
export function SiteSettingsPage() {
  const { siteId = '' } = useParams<{ siteId: string }>()
  const detail = useSiteDetail(siteId)

  if (detail.isError && !detail.data) {
    return (
      <div className="animate-slide-up">
        <ErrorState
          error={detail.error}
          onRetry={() => detail.refetch()}
          retrying={detail.isFetching}
        />
      </div>
    )
  }

  if (detail.isPending || !detail.data) {
    return (
      <div className="animate-slide-up flex flex-col gap-4">
        <Skeleton className="h-8 w-56 rounded-md" />
        <Skeleton className="h-64 w-full rounded-lg" />
      </div>
    )
  }

  const site = detail.data.site
  return (
    <SiteSettingsForm key={site.id} site={site} siteId={siteId} />
  )
}

function listenerSignature(
  addr: string,
  port: string,
  protocol: string,
  socket: SocketOpts,
): string {
  return JSON.stringify({
    addr: addr.trim(),
    port: port.trim(),
    protocol,
    socket: compactSocketOpts(socket),
  })
}

function SiteSettingsForm({ site, siteId }: { site: Site; siteId: string }) {
  const { t } = useTranslation()
  const toast = useToast()
  const queryClient = useQueryClient()
  const canWrite = useCanWrite()

  const [listenAddr, setListenAddr] = useState(site.listen_addr || '0.0.0.0')
  const [listenPort, setListenPort] = useState(
    site.listen_port !== undefined && site.listen_port !== null ? String(site.listen_port) : '',
  )
  const [protocol, setProtocol] = useState<'http' | 'https'>(
    site.protocol === 'https' ? 'https' : 'http',
  )
  const [unmatchedAction, setUnmatchedAction] = useState<UnmatchedAction>(() => {
    const value = site.unmatched_action
    return value === 'custom_response' || value === 'drop' ? value : 'not_found'
  })
  const [customResponse, setCustomResponse] = useState<Required<SiteCustomResponse>>(() =>
    normalizeCustomResponse(site.custom_response),
  )
  const [staticSite, setStaticSite] = useState<Required<SiteStaticSite>>(() =>
    normalizeStaticSite(site.static_site),
  )
  const [ipAclDefault, setIpAclDefault] = useState<IpAclDefault>(
    site.ip_acl_default === 'deny' ? 'deny' : 'allow',
  )
  const [socket, setSocket] = useState<Required<SocketOpts>>(() =>
    normalizeSocketOpts(site.socket_opts),
  )
  const [errors, setErrors] = useState<{ listenAddr?: string; listenPort?: string; top?: string }>({})
  const [applyOpen, setApplyOpen] = useState(false)

  const [baseline, setBaseline] = useState(() =>
    listenerSignature(
      site.listen_addr || '0.0.0.0',
      site.listen_port !== undefined && site.listen_port !== null ? String(site.listen_port) : '',
      site.protocol === 'https' ? 'https' : 'http',
      normalizeSocketOpts(site.socket_opts),
    ),
  )
  const currentSignature = listenerSignature(listenAddr, listenPort, protocol, socket)
  const listenerChanged = currentSignature !== baseline

  const save = useMutation({
    mutationFn: (data: UpdateSiteRequest) => sitesApi.update(siteId, data),
    onSuccess: () => {
      toast.success(t('pages.siteSettings.saved'), listenerLabel(site))
      void queryClient.invalidateQueries({ queryKey: siteKeys.all })
      if (listenerChanged) {
        setBaseline(currentSignature)
        setApplyOpen(true)
      }
    },
    onError: (err) => {
      if (err instanceof ApiError && (err.code === 'site.listener_conflict' || err.code === 'conflict')) {
        setErrors((e) => ({ ...e, top: localizedErrorMessage(err, t('errors.listenerConflict')) }))
        return
      }
      setErrors((e) => ({ ...e, top: localizedErrorMessage(err) }))
    },
    meta: { silentToast: true },
  })

  const updateCustomHeader = (index: number, patch: Partial<CustomResponseHeader>) => {
    setCustomResponse((c) => ({
      ...c,
      headers: (c.headers ?? []).map((h, i) => (i === index ? { ...h, ...patch } : h)),
    }))
  }

  const submit = () => {
    const next: typeof errors = {}
    if (!isValidBindAddr(listenAddr)) next.listenAddr = t('pages.portSites.listenAddrInvalid')
    if (!isValidPort(listenPort)) next.listenPort = t('pages.portSites.listenPortInvalid')
    const statusCode = Number(customResponse.status_code)
    if (!Number.isInteger(statusCode) || statusCode < 100 || statusCode > 599) {
      next.top = t('pages.siteSettings.statusCodeInvalid')
    }
    setErrors(next)
    if (Object.values(next).some(Boolean)) return

    const payload: UpdateSiteRequest = {
      listen_addr: listenAddr.trim(),
      listen_port: Number(listenPort.trim()),
      protocol,
      unmatched_action: unmatchedAction,
      custom_response: {
        status_code: statusCode,
        content_type: customResponse.content_type,
        body: customResponse.body,
        headers: (customResponse.headers ?? []).filter((h) => h.name.trim() !== ''),
      },
      static_site: {
        enabled: Boolean(staticSite.enabled),
        index_html: staticSite.index_html,
        status_code: Number(staticSite.status_code) || 200,
      },
      socket_opts: compactSocketOpts(socket),
      ip_acl_default: ipAclDefault,
    }
    save.mutate(payload)
  }

  const listenerPending =
    site.listener_state === 'pending' ||
    site.listener_state === 'failed' ||
    site.listener_state === 'applying'
  const readOnly = !canWrite

  return (
    <div className="animate-slide-up flex flex-col gap-6">
      <PageHeader
        title={t('pages.siteSettings.title')}
        description={t('pages.siteSettings.description')}
        actions={
          <div className="flex items-center gap-2">
            <ListenerStateBadge state={site.listener_state} />
            {listenerPending && (
              <Button
                variant="secondary"
                disabled={readOnly}
                onClick={() => setApplyOpen(true)}
              >
                {t('pages.portSites.applyNow')}
              </Button>
            )}
            {canWrite && (
              <Button variant="primary" loading={save.isPending} onClick={submit}>
                {t('common.save')}
              </Button>
            )}
          </div>
        }
      />

      {listenerPending && (
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2.5 text-[13px] text-fg">
          <span className="flex-1">{t('pages.portSites.pendingBanner')}</span>
          {site.listener_state === 'failed' && site.listener_state && (
            <span className="text-fg-danger">{t('pages.portSites.applyFailedBanner')}</span>
          )}
        </div>
      )}

      {errors.top && (
        <p
          role="alert"
          className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
        >
          {errors.top}
        </p>
      )}

      {/* ── Listener ─────────────────────────────────────────────── */}
      <Card>
        <CardHeader
          title={t('pages.siteSettings.listenerTitle')}
          description={t('pages.siteSettings.listenerDescription')}
        />
        <CardBody className="flex flex-col gap-4">
          {site.is_system && (
            <p className="rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
              {t('pages.siteSettings.systemSiteHint')}
            </p>
          )}
          <div className="grid gap-3 sm:grid-cols-[1fr_150px_150px]">
            <Input
              label={t('pages.portSites.listenAddr')}
              value={listenAddr}
              placeholder="0.0.0.0"
              hint={t('pages.portSites.listenAddrHint')}
              error={errors.listenAddr}
              disabled={readOnly}
              onChange={(e) => setListenAddr(e.target.value)}
            />
            <Input
              label={t('pages.portSites.listenPort')}
              type="number"
              min={1}
              max={65535}
              value={listenPort}
              error={errors.listenPort}
              disabled={readOnly}
              onChange={(e) => setListenPort(e.target.value)}
            />
            <Select
              label={t('pages.portSites.protocol')}
              value={protocol}
              disabled={readOnly}
              options={[
                { value: 'http', label: t('pages.portSites.protocolHttp') },
                { value: 'https', label: t('pages.portSites.protocolHttps') },
              ]}
              onChange={(e) => setProtocol(e.target.value === 'https' ? 'https' : 'http')}
            />
          </div>
          {listenerChanged && (
            <p className="text-xs text-fg-warning">{t('pages.siteSettings.listenerChangeHint')}</p>
          )}
        </CardBody>
      </Card>

      {/* ── Unmatched action + custom response ───────────────────── */}
      <Card>
        <CardHeader
          title={t('pages.siteSettings.unmatchedTitle')}
          description={t('pages.siteSettings.unmatchedDescription')}
        />
        <CardBody className="flex flex-col gap-4">
          <Select
            containerClassName="max-w-sm"
            label={t('pages.portSites.unmatchedAction')}
            value={unmatchedAction}
            disabled={readOnly}
            options={[
              { value: 'not_found', label: t('pages.portSites.unmatched.notFound') },
              { value: 'custom_response', label: t('pages.portSites.unmatched.customResponse') },
              { value: 'drop', label: t('pages.portSites.unmatched.drop') },
            ]}
            onChange={(e) => {
              const value = e.target.value
              setUnmatchedAction(value === 'custom_response' || value === 'drop' ? value : 'not_found')
            }}
          />
          {unmatchedAction === 'custom_response' && (
            <div className="flex flex-col gap-4 rounded-md border border-line bg-recessed/30 p-3">
              <div className="grid gap-3 sm:grid-cols-[140px_1fr]">
                <Input
                  label={t('pages.siteSettings.statusCode')}
                  type="number"
                  min={100}
                  max={599}
                  value={String(customResponse.status_code)}
                  disabled={readOnly}
                  onChange={(e) =>
                    setCustomResponse((c) => ({ ...c, status_code: Number(e.target.value) || 404 }))
                  }
                />
                <Input
                  label={t('pages.siteSettings.contentType')}
                  value={customResponse.content_type ?? ''}
                  disabled={readOnly}
                  onChange={(e) => setCustomResponse((c) => ({ ...c, content_type: e.target.value }))}
                />
              </div>
              <div className="flex flex-col gap-2">
                <div className="flex items-center justify-between">
                  <span className="text-[13px] font-medium text-fg-subtle">
                    {t('pages.siteSettings.responseHeaders')}
                  </span>
                  {!readOnly && (
                    <Button
                      size="sm"
                      variant="ghost"
                      icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
                      onClick={() =>
                        setCustomResponse((c) => ({
                          ...c,
                          headers: [...(c.headers ?? []), { name: '', value: '' }],
                        }))
                      }
                    >
                      {t('common.add')}
                    </Button>
                  )}
                </div>
                {(customResponse.headers ?? []).map((header, index) => (
                  <div key={index} className="flex items-center gap-2">
                    <div className="flex-1">
                      <Input
                        value={header.name}
                        placeholder="X-Custom"
                        aria-label={t('pages.siteSettings.headerName')}
                        disabled={readOnly}
                        onChange={(e) => updateCustomHeader(index, { name: e.target.value })}
                      />
                    </div>
                    <div className="flex-1">
                      <Input
                        value={header.value}
                        placeholder={t('common.value')}
                        aria-label={t('common.value')}
                        disabled={readOnly}
                        onChange={(e) => updateCustomHeader(index, { value: e.target.value })}
                      />
                    </div>
                    {!readOnly && (
                      <Button
                        size="icon"
                        variant="ghost"
                        aria-label={t('common.remove')}
                        className="hover:text-fg-danger"
                        onClick={() =>
                          setCustomResponse((c) => ({
                            ...c,
                            headers: (c.headers ?? []).filter((_, i) => i !== index),
                          }))
                        }
                        icon={<X weight="bold" className="h-4 w-4" />}
                      />
                    )}
                  </div>
                ))}
              </div>
              <Textarea
                label={t('pages.siteSettings.responseBody')}
                mono
                rows={5}
                value={customResponse.body ?? ''}
                disabled={readOnly}
                onChange={(e) => setCustomResponse((c) => ({ ...c, body: e.target.value }))}
              />
            </div>
          )}
        </CardBody>
      </Card>

      {/* ── Static page ──────────────────────────────────────────── */}
      <Card>
        <CardHeader
          title={t('pages.siteSettings.staticTitle')}
          description={t('pages.siteSettings.staticDescription')}
        />
        <CardBody className="flex flex-col gap-4">
          <Switch
            checked={Boolean(staticSite.enabled)}
            disabled={readOnly}
            onCheckedChange={(enabled) => setStaticSite((s) => ({ ...s, enabled }))}
            label={t('pages.siteSettings.staticEnabled')}
            description={t('pages.siteSettings.staticEnabledHint')}
          />
          {staticSite.enabled && (
            <>
              <Input
                containerClassName="max-w-[160px]"
                label={t('pages.siteSettings.statusCode')}
                type="number"
                min={100}
                max={599}
                value={String(staticSite.status_code)}
                disabled={readOnly}
                onChange={(e) =>
                  setStaticSite((s) => ({ ...s, status_code: Number(e.target.value) || 200 }))
                }
              />
              <Textarea
                label={t('pages.siteSettings.staticHtml')}
                mono
                rows={6}
                value={staticSite.index_html}
                disabled={readOnly}
                placeholder="<!doctype html><html>…</html>"
                onChange={(e) => setStaticSite((s) => ({ ...s, index_html: e.target.value }))}
              />
            </>
          )}
        </CardBody>
      </Card>

      {/* ── IP ACL ───────────────────────────────────────────────── */}
      <Card>
        <CardHeader
          title={t('pages.siteSettings.ipAclTitle')}
          description={t('pages.siteSettings.ipAclDescription')}
        />
        <CardBody className="flex flex-col gap-4">
          <Select
            containerClassName="max-w-sm"
            label={t('pages.siteSettings.ipAclDefault')}
            hint={t('pages.siteSettings.ipAclDefaultHint')}
            value={ipAclDefault}
            disabled={readOnly}
            options={[
              { value: 'allow', label: t('pages.siteSettings.ipAclDefaultAllow') },
              { value: 'deny', label: t('pages.siteSettings.ipAclDefaultDeny') },
            ]}
            onChange={(e) => setIpAclDefault(e.target.value === 'deny' ? 'deny' : 'allow')}
          />
          <SiteIpAclCard siteId={siteId} canWrite={canWrite} />
        </CardBody>
      </Card>

      {/* ── Advanced socket options ──────────────────────────────── */}
      <Card>
        <CardHeader
          title={t('pages.portSites.advancedSocket')}
          description={t('pages.siteSettings.socketDescription')}
        />
        <CardBody>
          <SocketOptionsFields
            value={socket}
            onChange={(next) => setSocket(normalizeSocketOpts(next))}
            disabled={readOnly}
          />
        </CardBody>
      </Card>

      {applyOpen && (
        <ApplyPortDialog
          open
          siteId={siteId}
          siteName={listenerLabel(site)}
          onClose={() => setApplyOpen(false)}
        />
      )}
    </div>
  )
}
