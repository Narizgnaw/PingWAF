import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Plus, Trash } from '@phosphor-icons/react'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Switch } from '@/components/ui/Switch'
import {
  emptyRouteForm,
  isValidRewritePath,
  isValidUpstreamHost,
  routeRewriteFlags,
  type RouteFormState,
} from '@/pages/sites/basic/types'
import type { IpGroupResponse, SetHeaderRule, UpstreamPool, VirtualSiteRoute } from '@/api/types'

function formFromRoute(route: VirtualSiteRoute): RouteFormState {
  return {
    name: route.name,
    matchType: route.match_type || 'prefix',
    path: route.path,
    priority: route.priority === null || route.priority === undefined ? '' : String(route.priority),
    poolId: route.pool_id,
    ipGroupId: route.ip_group_id ?? '',
    enabled: route.enabled,
    rewritePath: route.rewrite_path ?? '',
    stripPrefix: route.strip_prefix ?? false,
    upstreamHost: route.upstream_host ?? '',
  }
}

function newTempId() {
  return `tmp-${Math.random().toString(36).slice(2, 10)}`
}

/** Create/edit dialog for one virtual-site route (contract §4.2 fields). */
export function VirtualSiteRouteDialog({
  initial,
  pools,
  ipGroups,
  onClose,
  onSubmit,
}: {
  initial?: VirtualSiteRoute | null
  pools: UpstreamPool[]
  ipGroups: IpGroupResponse[]
  onClose: () => void
  onSubmit: (route: VirtualSiteRoute) => void
}) {
  const { t } = useTranslation()
  const editing = Boolean(initial)
  const [form, setForm] = useState<RouteFormState>(() =>
    initial ? formFromRoute(initial) : emptyRouteForm(pools[0]?.id ?? ''),
  )
  const [setHeaders, setSetHeaders] = useState<SetHeaderRule[]>(() =>
    (initial?.set_headers ?? []).map((h) => ({ ...h })),
  )
  const [error, setError] = useState<string | null>(null)

  const updateHeader = (index: number, patch: Partial<SetHeaderRule>) => {
    setSetHeaders((list) => list.map((h, i) => (i === index ? { ...h, ...patch } : h)))
  }

  const submit = () => {
    setError(null)
    const name = form.name.trim()
    if (!name || name.length > 100) {
      setError(t('pages.basic.errors.nameRequired'))
      return
    }
    const matchType = form.matchType
    const path = form.path.trim()
    if (!path || path.length > 512) {
      setError(t('pages.basic.errors.pathRequired'))
      return
    }
    if (matchType === 'regex') {
      try {
        new RegExp(path)
      } catch {
        setError(t('pages.basic.errors.regexInvalid'))
        return
      }
    } else if (!path.startsWith('/')) {
      setError(t('pages.basic.errors.pathStartSlash'))
      return
    }
    let priority: number | null = null
    if (form.priority.trim() !== '') {
      const parsed = Number(form.priority)
      if (!Number.isInteger(parsed) || parsed < 0 || parsed > 65535) {
        setError(t('pages.virtualSites.route.priorityInvalid'))
        return
      }
      priority = parsed
    }
    if (!form.poolId) {
      setError(t('pages.basic.errors.poolRequired'))
      return
    }
    const rewrite = form.rewritePath.trim()
    if (rewrite && !isValidRewritePath(rewrite)) {
      setError(t('errors.validation'))
      return
    }
    const upstreamHostRaw = form.upstreamHost.trim()
    if (upstreamHostRaw && !isValidUpstreamHost(upstreamHostRaw)) {
      setError(t('pages.routes.upstreamHostHint'))
      return
    }
    const { strip_prefix, rewrite_path } = routeRewriteFlags(form)
    const headers = setHeaders
      .filter((h) => h.name.trim() !== '')
      .map((h) => ({ name: h.name.trim(), value: h.value, mode: h.mode || 'set' }))

    onSubmit({
      id: initial?.id ?? newTempId(),
      virtual_site_id: initial?.virtual_site_id,
      name,
      match_type: matchType,
      path,
      priority,
      pool_id: form.poolId,
      ip_group_id: form.ipGroupId === '' ? null : form.ipGroupId,
      strip_prefix,
      rewrite_path,
      upstream_host: upstreamHostRaw === '' ? null : upstreamHostRaw,
      set_headers: headers,
      enabled: form.enabled,
    })
  }

  return (
    <Dialog
      open
      onClose={onClose}
      size="lg"
      title={
        editing ? t('pages.virtualSites.route.editTitle') : t('pages.virtualSites.route.createTitle')
      }
      description={t('pages.virtualSites.route.description')}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" onClick={submit}>
            {editing ? t('common.save') : t('common.create')}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        {error && (
          <p
            role="alert"
            className="rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
          >
            {error}
          </p>
        )}
        <div className="grid gap-3 sm:grid-cols-2">
          <Input
            label={t('pages.basic.routeName')}
            value={form.name}
            onChange={(e) => setForm((f) => ({ ...f, name: e.target.value }))}
            autoFocus
          />
          <Select
            label={t('pages.basic.matchType')}
            value={form.matchType}
            options={['prefix', 'exact', 'regex'].map((m) => ({
              value: m,
              label: t(`pages.basic.match.${m}`, m),
            }))}
            onChange={(e) => setForm((f) => ({ ...f, matchType: e.target.value }))}
          />
        </div>
        <Input
          label={t('pages.basic.routePath')}
          value={form.path}
          className="pw-mono text-[13px]"
          placeholder={form.matchType === 'regex' ? '^/api/v[0-9]+/' : '/api'}
          hint={form.matchType === 'regex' ? t('pages.basic.pathRegexHint') : t('pages.basic.routePathHint')}
          onChange={(e) => setForm((f) => ({ ...f, path: e.target.value }))}
        />
        <div className="grid gap-3 sm:grid-cols-2">
          <Select
            label={t('pages.basic.targetPool')}
            value={form.poolId}
            options={pools.map((p) => ({
              value: p.id,
              label: p.is_default ? `${p.name} (${t('pages.basic.defaultBadge')})` : p.name,
            }))}
            onChange={(e) => setForm((f) => ({ ...f, poolId: e.target.value }))}
          />
          <Input
            label={t('pages.basic.priority')}
            type="number"
            min={0}
            max={65535}
            value={form.priority}
            hint={t('pages.virtualSites.route.priorityHint')}
            onChange={(e) => setForm((f) => ({ ...f, priority: e.target.value }))}
          />
        </div>
        <div className="grid gap-3 sm:grid-cols-2">
          <Select
            label={t('pages.basic.ipGroup')}
            value={form.ipGroupId}
            options={[
              { value: '', label: t('pages.basic.ipGroupNone') },
              ...ipGroups.map((g) => ({ value: g.id, label: g.name })),
            ]}
            onChange={(e) => setForm((f) => ({ ...f, ipGroupId: e.target.value }))}
          />
          <Input
            label={t('pages.routes.upstreamHost')}
            value={form.upstreamHost}
            placeholder="origin.internal"
            hint={t('pages.routes.upstreamHostHint')}
            onChange={(e) => setForm((f) => ({ ...f, upstreamHost: e.target.value }))}
          />
        </div>
        <div className="grid gap-3 sm:grid-cols-2">
          <Input
            label={t('pages.routes.rewritePath')}
            value={form.rewritePath}
            className="pw-mono text-[13px]"
            placeholder="/v2"
            disabled={form.matchType !== 'prefix'}
            hint={t('pages.virtualSites.route.rewriteHint')}
            onChange={(e) => setForm((f) => ({ ...f, rewritePath: e.target.value }))}
          />
          <div className="flex items-end pb-1">
            <Switch
              checked={form.stripPrefix}
              disabled={form.matchType !== 'prefix' || form.rewritePath.trim() !== ''}
              onCheckedChange={(stripPrefix) => setForm((f) => ({ ...f, stripPrefix }))}
              label={t('pages.routes.stripPrefix')}
            />
          </div>
        </div>

        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between">
            <span className="text-[13px] font-medium text-fg-subtle">
              {t('pages.virtualSites.route.setHeaders')}
            </span>
            <Button
              size="sm"
              variant="ghost"
              icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
              onClick={() => setSetHeaders((list) => [...list, { name: '', value: '', mode: 'set' }])}
            >
              {t('common.add')}
            </Button>
          </div>
          {setHeaders.length === 0 && (
            <p className="text-xs text-fg-subtle">{t('pages.virtualSites.route.setHeadersEmpty')}</p>
          )}
          {setHeaders.map((header, index) => (
            <div key={index} className="flex items-center gap-2">
              <div className="w-[90px]">
                <Select
                  value={header.mode || 'set'}
                  aria-label={t('pages.virtualSites.route.headerMode')}
                  options={[
                    { value: 'set', label: 'set' },
                    { value: 'add', label: 'add' },
                  ]}
                  onChange={(e) => updateHeader(index, { mode: e.target.value })}
                />
              </div>
              <div className="min-w-[100px] flex-1">
                <Input
                  value={header.name}
                  placeholder="X-Origin"
                  aria-label={t('pages.siteSettings.headerName')}
                  onChange={(e) => updateHeader(index, { name: e.target.value })}
                />
              </div>
              <div className="min-w-[100px] flex-1">
                <Input
                  value={header.value}
                  placeholder={t('common.value')}
                  aria-label={t('common.value')}
                  onChange={(e) => updateHeader(index, { value: e.target.value })}
                />
              </div>
              <Button
                size="icon"
                variant="ghost"
                aria-label={t('common.remove')}
                className="hover:text-fg-danger"
                onClick={() => setSetHeaders((list) => list.filter((_, i) => i !== index))}
                icon={<Trash weight="duotone" className="h-4 w-4" />}
              />
            </div>
          ))}
          <p className="text-xs text-fg-subtle">{t('pages.virtualSites.route.setHeadersHint')}</p>
        </div>

        <Switch
          checked={form.enabled}
          onCheckedChange={(enabled) => setForm((f) => ({ ...f, enabled }))}
          label={t('common.enabled')}
        />
      </div>
    </Dialog>
  )
}
