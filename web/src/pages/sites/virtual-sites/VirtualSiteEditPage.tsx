import { useMemo, useRef, useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowLeft,
  Certificate,
  Globe,
  PencilSimple,
  Plus,
  ShieldCheck,
  Trash,
} from '@phosphor-icons/react'
import { PageHeader } from '@/components/PageHeader'
import { Card, CardBody, CardHeader } from '@/components/ui/Card'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Textarea } from '@/components/ui/Textarea'
import { Switch } from '@/components/ui/Switch'
import { Badge } from '@/components/ui/Badge'
import { PillMultiSelect } from '@/components/ui/MultiSelect'
import { Skeleton } from '@/components/ui/Skeleton'
import { ErrorState } from '@/components/ErrorState'
import { useToast } from '@/components/ui/Toast'
import { sitesApi, siteKeys } from '@/api/sites'
import { virtualSitesApi, virtualSiteKeys } from '@/api/virtualSites'
import { ipGroupsApi, ipGroupKeys } from '@/api/ipGroups'
import { ApiError } from '@/api/client'
import { errorMessage } from '@/api/errors'
import { localizedErrorMessage } from '@/lib/errorMessages'
import { validateIpCidr } from '@/api/ipRules'
import { useCanWrite } from '@/hooks'
import { formatDateTime } from '@/lib/format'
import { HTTP_METHODS } from '@/lib/portSites'
import { HostPatternEditor } from './HostPatternEditor'
import { ConditionListEditor } from './ConditionListEditor'
import { SimulatorPanel } from './SimulatorPanel'
import { VirtualSiteRouteDialog } from './VirtualSiteRouteDialog'
import type {
  CreateVirtualSiteRequest,
  CreateVirtualSiteRouteRequest,
  HostPattern,
  IpGroupResponse,
  MatchCondition,
  SiteStaticSite,
  UpdateVirtualSiteRequest,
  UpstreamPool,
  VirtualSite,
  VirtualSiteRoute,
  VirtualSiteSsl,
} from '@/api/types'

/* ── Helpers ──────────────────────────────────────────────────────── */

function asRouteList(res: unknown): VirtualSiteRoute[] {
  if (Array.isArray(res)) return res as VirtualSiteRoute[]
  if (res && typeof res === 'object') {
    const items = (res as { items?: unknown }).items
    if (Array.isArray(items)) return items as VirtualSiteRoute[]
  }
  return []
}

function routePayload(route: VirtualSiteRoute): CreateVirtualSiteRouteRequest {
  return {
    name: route.name,
    match_type: route.match_type || 'prefix',
    path: route.path,
    priority: route.priority ?? null,
    pool_id: route.pool_id,
    ip_group_id: route.ip_group_id ?? null,
    strip_prefix: Boolean(route.strip_prefix),
    rewrite_path: route.rewrite_path ?? null,
    upstream_host: route.upstream_host ?? null,
    set_headers: route.set_headers ?? [],
    enabled: route.enabled,
  }
}

function routeComparable(route: VirtualSiteRoute): string {
  return JSON.stringify(routePayload(route))
}

function validationErrorMessages(err: unknown): string[] | null {
  if (!(err instanceof ApiError)) return null
  if (err.code !== 'vhost.validation_failed' && err.code !== 'validation_failed') return null
  const details = err.details
  if (!details || typeof details !== 'object') return []
  const errors = (details as { errors?: unknown }).errors
  if (!Array.isArray(errors)) return []
  return errors.map((item) => {
    if (typeof item === 'string') return item
    if (item && typeof item === 'object') {
      const rec = item as Record<string, unknown>
      const field = typeof rec.field === 'string' ? `${rec.field}: ` : ''
      const message =
        typeof rec.message === 'string'
          ? rec.message
          : typeof rec.code === 'string'
            ? rec.code
            : JSON.stringify(item)
      return `${field}${message}`
    }
    return String(item)
  })
}

/* ── Page shell (loading / fetching) ──────────────────────────────── */

export function VirtualSiteEditPage() {
  const { siteId = '', vsId } = useParams<{ siteId: string; vsId?: string }>()
  const editing = Boolean(vsId)

  const vsiteQuery = useQuery({
    queryKey: virtualSiteKeys.detail(siteId, vsId ?? ''),
    queryFn: () => virtualSitesApi.get(siteId, vsId as string),
    enabled: editing && Boolean(siteId),
  })
  const routesQuery = useQuery({
    queryKey: virtualSiteKeys.routes(siteId, vsId ?? ''),
    queryFn: async () => asRouteList(await virtualSitesApi.listRoutes(siteId, vsId as string)),
    enabled: editing && Boolean(siteId),
  })
  const poolsQuery = useQuery({
    queryKey: siteKeys.pools(siteId),
    queryFn: () => sitesApi.listPools(siteId),
    enabled: Boolean(siteId),
    retry: false,
  })
  const ipGroupsQuery = useQuery({
    queryKey: ipGroupKeys.list({ page_size: 100 }),
    queryFn: () => ipGroupsApi.list({ page_size: 100 }),
    retry: false,
  })
  const sslQuery = useQuery({
    queryKey: virtualSiteKeys.ssl(siteId, vsId ?? ''),
    queryFn: () => virtualSitesApi.getSsl(siteId, vsId as string),
    enabled: editing && Boolean(siteId),
    retry: false,
  })

  if (editing && vsiteQuery.isError && !vsiteQuery.data) {
    return (
      <div className="animate-slide-up">
        <ErrorState
          error={vsiteQuery.error}
          onRetry={() => vsiteQuery.refetch()}
          retrying={vsiteQuery.isFetching}
        />
      </div>
    )
  }
  if (editing && (vsiteQuery.isPending || routesQuery.isPending)) {
    return (
      <div className="animate-slide-up flex flex-col gap-4">
        <Skeleton className="h-8 w-56 rounded-md" />
        <Skeleton className="h-72 w-full rounded-lg" />
      </div>
    )
  }

  const vsite = vsiteQuery.data ?? null
  const pools = poolsQuery.data ?? []
  const ipGroups: IpGroupResponse[] = ipGroupsQuery.data?.items ?? []

  return (
    <VirtualSiteEditor
      key={vsite?.id ?? 'new'}
      siteId={siteId}
      editing={editing}
      initial={vsite}
      initialRoutes={asRouteList(routesQuery.data)}
      pools={pools}
      ipGroups={ipGroups}
      ssl={sslQuery.data ?? null}
    />
  )
}

/* ── Editor ───────────────────────────────────────────────────────── */

interface VsFormState {
  name: string
  remark: string
  enabled: boolean
  priority: string
  isDefault: boolean
  hosts: HostPattern[]
  matchHeaders: MatchCondition[]
  matchQuery: MatchCondition[]
  matchCookies: MatchCondition[]
  matchMethods: string[]
  matchIpRangesText: string
  defaultPoolId: string
  staticEnabled: boolean
  staticHtml: string
  staticStatus: string
  settings: Record<string, unknown> | null
}

function initialForm(vsite: VirtualSite | null): VsFormState {
  const staticSite: SiteStaticSite = vsite?.static_site ?? {}
  return {
    name: vsite?.name ?? '',
    remark: vsite?.remark ?? '',
    enabled: vsite?.enabled ?? true,
    priority: String(vsite?.priority ?? 100),
    isDefault: vsite?.is_default ?? false,
    hosts: (vsite?.hosts ?? []).map((h) => ({ ...h })),
    matchHeaders: (vsite?.match_headers ?? []).map((c) => ({ ...c })),
    matchQuery: (vsite?.match_query ?? []).map((c) => ({ ...c })),
    matchCookies: (vsite?.match_cookies ?? []).map((c) => ({ ...c })),
    matchMethods: [...(vsite?.match_methods ?? [])],
    matchIpRangesText: (vsite?.match_ip_ranges ?? []).join('\n'),
    defaultPoolId: vsite?.default_pool_id ?? '',
    staticEnabled: Boolean(staticSite.enabled),
    staticHtml: staticSite.index_html ?? '',
    staticStatus: String(staticSite.status_code ?? 200),
    settings: vsite?.settings ?? {},
  }
}

function VirtualSiteEditor({
  siteId,
  editing,
  initial,
  initialRoutes,
  pools,
  ipGroups,
  ssl,
}: {
  siteId: string
  editing: boolean
  initial: VirtualSite | null
  initialRoutes: VirtualSiteRoute[]
  pools: UpstreamPool[]
  ipGroups: IpGroupResponse[]
  ssl: VirtualSiteSsl | null
}) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const toast = useToast()
  const queryClient = useQueryClient()
  const canWrite = useCanWrite()
  const vsId = initial?.id ?? ''

  const [form, setForm] = useState<VsFormState>(() => initialForm(initial))
  const [routes, setRoutes] = useState<VirtualSiteRoute[]>(() => initialRoutes.map((r) => ({ ...r })))
  const originalRoutesRef = useRef<VirtualSiteRoute[]>(initialRoutes.map((r) => ({ ...r })))
  const [routeDialog, setRouteDialog] = useState<
    { mode: 'create' } | { mode: 'edit'; route: VirtualSiteRoute } | null
  >(null)
  const [errors, setErrors] = useState<{ top?: string; list?: string[]; name?: string }>({})
  const [pendingDeleteRoute, setPendingDeleteRoute] = useState<VirtualSiteRoute | null>(null)

  const poolById = useMemo(() => new Map(pools.map((p) => [p.id, p])), [pools])
  const ipGroupById = useMemo(() => new Map(ipGroups.map((g) => [g.id, g])), [ipGroups])

  const patch = (next: Partial<VsFormState>) => setForm((f) => ({ ...f, ...next }))

  const setDefaults = (checked: boolean) => {
    if (checked) {
      patch({
        isDefault: true,
        priority: '0',
        hosts: [],
        matchHeaders: [],
        matchQuery: [],
        matchCookies: [],
        matchMethods: [],
        matchIpRangesText: '',
      })
    } else {
      patch({ isDefault: false })
    }
  }

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: virtualSiteKeys.all })
    void queryClient.invalidateQueries({ queryKey: siteKeys.all })
  }

  const save = useMutation({
    mutationFn: async () => {
      const name = form.name.trim()
      if (!name) throw new Error(t('pages.virtualSites.nameRequired'))
      if (name.length > 200) throw new Error(t('pages.virtualSites.nameRequired'))

      let priority: number
      if (form.isDefault) {
        priority = 0
      } else {
        const parsed = Number(form.priority.trim() === '' ? '100' : form.priority.trim())
        if (!Number.isInteger(parsed) || parsed < 0 || parsed > 1000000) {
          throw new Error(t('pages.virtualSites.priorityInvalid'))
        }
        priority = parsed
      }

      const ranges: string[] = []
      for (const line of form.matchIpRangesText.split(/[\r\n,]+/)) {
        const value = line.trim()
        if (!value) continue
        if (validateIpCidr(value) !== null) {
          throw new Error(t('pages.virtualSites.ipInvalid', { value }))
        }
        ranges.push(value)
      }

      if (!form.isDefault && form.hosts.length === 0) {
        const hasOther =
          form.matchHeaders.some((c) => c.name.trim()) ||
          form.matchQuery.some((c) => c.name.trim()) ||
          form.matchCookies.some((c) => c.name.trim()) ||
          form.matchMethods.length > 0 ||
          ranges.length > 0
        if (!hasOther) {
          throw new Error(t('pages.virtualSites.conditionRequired'))
        }
      }

      for (const host of form.hosts) {
        if (host.type !== 'any' && !(host.value ?? '').trim()) {
          throw new Error(t('pages.virtualSites.hostValueRequired'))
        }
      }
      for (const cond of [...form.matchHeaders, ...form.matchQuery, ...form.matchCookies]) {
        if (!cond.name.trim()) throw new Error(t('pages.virtualSites.conditionNameRequired'))
        if (cond.op === 'equals' && (cond.value ?? '') === '') {
          throw new Error(t('pages.virtualSites.conditionValueRequired'))
        }
      }

      const cleanCond = (list: MatchCondition[]): MatchCondition[] =>
        list
          .filter((c) => c.name.trim())
          .map((c) => ({
            name: c.name.trim(),
            op: c.op || 'equals',
            value: c.op === 'exists' ? null : (c.value ?? ''),
            case_sensitive: Boolean(c.case_sensitive),
          }))

      const staticCode = Number(form.staticStatus)
      const payload: CreateVirtualSiteRequest = {
        name,
        remark: form.remark.trim() || null,
        enabled: form.enabled,
        priority,
        is_default: form.isDefault,
        hosts: form.isDefault
          ? []
          : form.hosts
              .filter((h) => h.type === 'any' || (h.value ?? '').trim())
              .map((h) => ({
                type: h.type || 'exact',
                value: h.type === 'any' ? '' : (h.value ?? '').trim(),
              })),
        match_headers: form.isDefault ? [] : cleanCond(form.matchHeaders),
        match_query: form.isDefault ? [] : cleanCond(form.matchQuery),
        match_cookies: form.isDefault ? [] : cleanCond(form.matchCookies),
        match_methods: form.isDefault ? [] : form.matchMethods,
        match_ip_ranges: form.isDefault ? [] : ranges,
        default_pool_id: form.defaultPoolId || null,
        static_site: {
          enabled: form.staticEnabled,
          index_html: form.staticHtml,
          status_code: Number.isInteger(staticCode) && staticCode >= 100 && staticCode <= 599
            ? staticCode
            : 200,
        },
        settings: form.settings ?? {},
      }

      const failures: string[] = []

      if (!editing) {
        const created = await virtualSitesApi.create(siteId, payload)
        const createdId = created?.id
        if (createdId) {
          for (const route of routes) {
            try {
              await virtualSitesApi.createRoute(siteId, createdId, routePayload(route))
            } catch (err) {
              failures.push(`${route.name}: ${errorMessage(err)}`)
            }
          }
        }
        return { createdId, failures }
      }

      await virtualSitesApi.update(siteId, vsId, payload as UpdateVirtualSiteRequest)

      const original = originalRoutesRef.current
      const originalIds = new Set(original.map((r) => r.id))
      const localIds = new Set(routes.map((r) => r.id))
      for (const orig of original) {
        if (!localIds.has(orig.id)) {
          try {
            await virtualSitesApi.deleteRoute(siteId, vsId, orig.id)
          } catch (err) {
            failures.push(`${orig.name}: ${errorMessage(err)}`)
          }
        }
      }
      const nextLocal: VirtualSiteRoute[] = []
      for (const route of routes) {
        if (!originalIds.has(route.id)) {
          try {
            const created = await virtualSitesApi.createRoute(siteId, vsId, routePayload(route))
            nextLocal.push({ ...route, id: created?.id ?? route.id })
          } catch (err) {
            failures.push(`${route.name}: ${errorMessage(err)}`)
            nextLocal.push(route)
          }
        } else {
          const orig = original.find((o) => o.id === route.id)
          if (orig && routeComparable(orig) !== routeComparable(route)) {
            try {
              await virtualSitesApi.updateRoute(siteId, vsId, route.id, routePayload(route))
            } catch (err) {
              failures.push(`${route.name}: ${errorMessage(err)}`)
            }
          }
          nextLocal.push(route)
        }
      }
      setRoutes(nextLocal)
      originalRoutesRef.current = nextLocal.map((r) => ({ ...r }))
      return { createdId: vsId, failures }
    },
    onSuccess: (result) => {
      invalidate()
      if (result.failures.length > 0) {
        toast.warning(t('pages.virtualSites.savedWithRouteErrors'), result.failures.slice(0, 2).join('; '))
      } else {
        toast.success(editing ? t('pages.virtualSites.updated') : t('pages.virtualSites.created'), form.name.trim())
      }
      if (!editing && result.createdId) {
        navigate(`/sites/${siteId}/virtual-sites/${result.createdId}`, { replace: true })
      }
    },
    onError: (err) => {
      const list = validationErrorMessages(err)
      if (list) {
        setErrors({ top: t('errors.vhostValidation'), list })
        return
      }
      if (err instanceof ApiError && err.code === 'vhost.host_conflict') {
        setErrors({ top: localizedErrorMessage(err, t('errors.vhostHostConflict')) })
        return
      }
      if (err instanceof ApiError && err.code === 'vhost.default_conflict') {
        setErrors({ top: localizedErrorMessage(err, t('errors.vhostDefaultConflict')) })
        return
      }
      setErrors({ top: localizedErrorMessage(err) })
    },
    meta: { silentToast: true },
  })

  const submit = () => {
    setErrors({})
    save.mutate()
  }

  const applyRoute = (route: VirtualSiteRoute) => {
    if (routeDialog?.mode === 'edit') {
      setRoutes((list) => list.map((r) => (r.id === route.id ? route : r)))
    } else {
      setRoutes((list) => [...list, route])
    }
    setRouteDialog(null)
  }

  const conflictSsl = ssl && (ssl.has_certificate === false)

  return (
    <div className="animate-slide-up">
      <PageHeader
        title={
          editing
            ? t('pages.virtualSites.editTitle', { name: initial?.name || '' })
            : t('pages.virtualSites.createTitle')
        }
        description={t('pages.virtualSites.editDescription')}
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              icon={<ArrowLeft weight="bold" className="h-4 w-4" />}
              onClick={() => navigate(`/sites/${siteId}/virtual-sites`)}
            >
              {t('common.back')}
            </Button>
            {canWrite && (
              <Button variant="primary" loading={save.isPending} onClick={submit}>
                {t('common.save')}
              </Button>
            )}
          </div>
        }
      />

      {errors.top && (
        <div
          role="alert"
          className="mb-4 rounded-md border border-danger/40 bg-danger/8 px-3 py-2 text-[13px] text-fg-danger"
        >
          <p>{errors.top}</p>
          {errors.list && errors.list.length > 0 && (
            <ul className="mt-1 list-disc pl-5 text-xs">
              {errors.list.map((message, index) => (
                <li key={index}>{message}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_360px]">
        <div className="flex flex-col gap-6">
          {/* ── Basic ─────────────────────────────────────────────── */}
          <Card>
            <CardHeader
              title={t('pages.virtualSites.sections.basic')}
              description={t('pages.virtualSites.sections.basicHint')}
            />
            <CardBody className="flex flex-col gap-4">
              <div className="grid gap-3 sm:grid-cols-2">
                <Input
                  label={t('common.name')}
                  value={form.name}
                  disabled={!canWrite}
                  error={errors.name}
                  placeholder="api.example.com"
                  onChange={(e) => patch({ name: e.target.value })}
                  required
                />
                <Input
                  label={t('pages.virtualSites.priority')}
                  type="number"
                  min={form.isDefault ? 0 : 1}
                  max={1000000}
                  value={form.priority}
                  disabled={!canWrite || form.isDefault}
                  hint={
                    form.isDefault
                      ? t('pages.virtualSites.defaultPriorityHint')
                      : t('pages.virtualSites.priorityHint')
                  }
                  onChange={(e) => patch({ priority: e.target.value })}
                />
              </div>
              <Input
                label={t('pages.virtualSites.remark')}
                value={form.remark}
                disabled={!canWrite}
                onChange={(e) => patch({ remark: e.target.value })}
              />
              <div className="grid gap-4 sm:grid-cols-2">
                <Switch
                  checked={form.enabled}
                  disabled={!canWrite}
                  onCheckedChange={(enabled) => patch({ enabled })}
                  label={t('pages.virtualSites.enabled')}
                  description={t('pages.virtualSites.enabledHint')}
                />
                <Switch
                  checked={form.isDefault}
                  disabled={!canWrite}
                  onCheckedChange={setDefaults}
                  label={t('pages.virtualSites.isDefault')}
                  description={t('pages.virtualSites.isDefaultHint')}
                />
              </div>
              <div className="flex flex-col gap-2">
                <Select
                  label={t('pages.virtualSites.defaultPool')}
                  value={form.defaultPoolId}
                  disabled={!canWrite}
                  hint={t('pages.virtualSites.defaultPoolHint')}
                  options={[
                    { value: '', label: t('pages.virtualSites.noPool') },
                    ...pools.map((pool) => ({
                      value: pool.id,
                      label: pool.is_default
                        ? `${pool.name} (${t('pages.basic.defaultBadge')})`
                        : pool.name,
                    })),
                  ]}
                  onChange={(e) => patch({ defaultPoolId: e.target.value })}
                />
                <Link
                  to={`/sites/${siteId}/basic`}
                  className="self-start text-xs font-medium text-link hover:underline"
                >
                  {t('pages.virtualSites.managePools')}
                </Link>
              </div>
            </CardBody>
          </Card>

          {/* ── Match conditions ──────────────────────────────────── */}
          <Card>
            <CardHeader
              title={t('pages.virtualSites.sections.match')}
              description={t('pages.virtualSites.sections.matchHint')}
            />
            <CardBody className="flex flex-col gap-5">
              {form.isDefault && (
                <p className="rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
                  {t('pages.virtualSites.defaultNoConditions')}
                </p>
              )}
              <HostPatternEditor
                hosts={form.hosts}
                disabled={!canWrite || form.isDefault}
                onChange={(hosts) => patch({ hosts })}
              />
              <ConditionListEditor
                label={t('pages.virtualSites.headersLabel')}
                hint={t('pages.virtualSites.conditionHint')}
                list={form.matchHeaders}
                disabled={!canWrite || form.isDefault}
                onChange={(matchHeaders) => patch({ matchHeaders })}
              />
              <ConditionListEditor
                label={t('pages.virtualSites.queryLabel')}
                list={form.matchQuery}
                disabled={!canWrite || form.isDefault}
                onChange={(matchQuery) => patch({ matchQuery })}
              />
              <ConditionListEditor
                label={t('pages.virtualSites.cookiesLabel')}
                list={form.matchCookies}
                disabled={!canWrite || form.isDefault}
                onChange={(matchCookies) => patch({ matchCookies })}
              />
              <PillMultiSelect
                label={t('pages.virtualSites.methodsLabel')}
                hint={t('pages.virtualSites.methodsHint')}
                options={HTTP_METHODS.map((method) => ({ value: method, label: method }))}
                value={form.matchMethods}
                disabled={!canWrite || form.isDefault}
                onChange={(matchMethods) => patch({ matchMethods })}
              />
              <Textarea
                label={t('pages.virtualSites.ipRangesLabel')}
                hint={t('pages.virtualSites.ipRangesHint')}
                className="pw-mono text-[13px]"
                rows={2}
                value={form.matchIpRangesText}
                disabled={!canWrite || form.isDefault}
                placeholder={'10.0.0.0/8\n203.0.113.0/24'}
                onChange={(e) => patch({ matchIpRangesText: e.target.value })}
              />
            </CardBody>
          </Card>

          {/* ── Routes ────────────────────────────────────────────── */}
          <Card>
            <CardHeader
              title={t('pages.virtualSites.sections.routes')}
              description={t('pages.virtualSites.sections.routesHint')}
              action={
                canWrite ? (
                  <Button
                    size="sm"
                    variant="secondary"
                    icon={<Plus weight="bold" className="h-3.5 w-3.5" />}
                    onClick={() => setRouteDialog({ mode: 'create' })}
                  >
                    {t('pages.virtualSites.route.add')}
                  </Button>
                ) : undefined
              }
            />
            <CardBody className="p-0">
              {routes.length === 0 ? (
                <p className="px-5 py-6 text-center text-[13px] text-fg-subtle">
                  {t('pages.virtualSites.route.empty')}
                </p>
              ) : (
                <div className="overflow-x-auto">
                  <table className="w-full min-w-[760px] text-left text-[13px]">
                    <thead className="border-b border-line bg-recessed/40 text-xs text-fg-subtle">
                      <tr>
                        <th className="px-4 py-2 font-medium">{t('common.name')}</th>
                        <th className="px-3 py-2 font-medium">{t('pages.basic.routePath')}</th>
                        <th className="px-3 py-2 font-medium">{t('pages.basic.targetPool')}</th>
                        <th className="px-3 py-2 font-medium">{t('pages.basic.ipGroup')}</th>
                        <th className="px-3 py-2 font-medium">{t('pages.basic.priority')}</th>
                        <th className="px-3 py-2 font-medium">{t('common.enabled')}</th>
                        <th className="px-4 py-2 text-right font-medium">{t('common.actions')}</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-line">
                      {routes.map((route) => {
                        const pool = poolById.get(route.pool_id)
                        const group = route.ip_group_id ? ipGroupById.get(route.ip_group_id) : null
                        return (
                          <tr key={route.id} className="align-top">
                            <td className="px-4 py-2.5">
                              <p className="font-medium text-fg-strong">{route.name}</p>
                              <p className="text-xs text-fg-subtle">
                                {t(`pages.basic.match.${route.match_type}`, route.match_type)}
                              </p>
                            </td>
                            <td className="px-3 py-2.5">
                              <span className="pw-mono text-fg">{route.path}</span>
                              <div className="mt-1 flex flex-wrap gap-1">
                                {route.rewrite_path && (
                                  <Badge tone="brand" size="sm">→ {route.rewrite_path}</Badge>
                                )}
                                {route.strip_prefix && !route.rewrite_path && (
                                  <Badge tone="brand" size="sm">{t('pages.routes.stripPrefix')}</Badge>
                                )}
                                {route.upstream_host && (
                                  <Badge tone="neutral" size="sm">{`Host: ${route.upstream_host}`}</Badge>
                                )}
                                {(route.set_headers ?? []).length > 0 && (
                                  <Badge tone="neutral" size="sm">
                                    {t('pages.virtualSites.route.headersCount', {
                                      count: (route.set_headers ?? []).length,
                                    })}
                                  </Badge>
                                )}
                              </div>
                            </td>
                            <td className="px-3 py-2.5">
                              {pool ? (
                                <span className="text-fg">{pool.name}</span>
                              ) : (
                                <span className="text-fg-danger">{t('pages.basic.missingPool')}</span>
                              )}
                            </td>
                            <td className="px-3 py-2.5">
                              {group ? (
                                <Badge tone="brand">{group.name}</Badge>
                              ) : route.ip_group_id ? (
                                <Badge tone="warning">{t('pages.basic.ipGroupMissing')}</Badge>
                              ) : (
                                <span className="text-fg-subtle">—</span>
                              )}
                            </td>
                            <td className="px-3 py-2.5 tabular-nums text-fg-subtle">
                              {route.priority ?? t('pages.basic.auto')}
                            </td>
                            <td className="px-3 py-2.5">
                              <Switch
                                size="sm"
                                checked={route.enabled}
                                disabled={!canWrite}
                                aria-label={`${t('common.enabled')}: ${route.name}`}
                                onCheckedChange={(enabled) =>
                                  setRoutes((list) =>
                                    list.map((r) => (r.id === route.id ? { ...r, enabled } : r)),
                                  )
                                }
                              />
                            </td>
                            <td className="px-4 py-2.5">
                              <div className="flex items-center justify-end gap-1">
                                {canWrite && (
                                  <>
                                    <Button
                                      size="icon"
                                      variant="ghost"
                                      aria-label={t('common.edit')}
                                      onClick={() => setRouteDialog({ mode: 'edit', route })}
                                      icon={<PencilSimple weight="duotone" className="h-4 w-4" />}
                                    />
                                    <Button
                                      size="icon"
                                      variant="ghost"
                                      aria-label={t('common.delete')}
                                      className="hover:text-fg-danger"
                                      onClick={() => setPendingDeleteRoute(route)}
                                      icon={<Trash weight="duotone" className="h-4 w-4" />}
                                    />
                                  </>
                                )}
                              </div>
                            </td>
                          </tr>
                        )
                      })}
                    </tbody>
                  </table>
                </div>
              )}
              <p className="border-t border-line px-4 py-2 text-xs text-fg-subtle">
                {t('pages.virtualSites.route.saveHint')}
              </p>
            </CardBody>
          </Card>

          {/* ── Static page ───────────────────────────────────────── */}
          <Card>
            <CardHeader
              title={t('pages.virtualSites.sections.static')}
              description={t('pages.virtualSites.sections.staticHint')}
            />
            <CardBody className="flex flex-col gap-4">
              <Switch
                checked={form.staticEnabled}
                disabled={!canWrite}
                onCheckedChange={(staticEnabled) => patch({ staticEnabled })}
                label={t('pages.siteSettings.staticEnabled')}
                description={t('pages.siteSettings.staticEnabledHint')}
              />
              {form.staticEnabled && (
                <>
                  <Input
                    containerClassName="max-w-[160px]"
                    label={t('pages.siteSettings.statusCode')}
                    type="number"
                    min={100}
                    max={599}
                    value={form.staticStatus}
                    disabled={!canWrite}
                    onChange={(e) => patch({ staticStatus: e.target.value })}
                  />
                  <Textarea
                    label={t('pages.siteSettings.staticHtml')}
                    className="pw-mono text-[13px]"
                    rows={5}
                    value={form.staticHtml}
                    disabled={!canWrite}
                    onChange={(e) => patch({ staticHtml: e.target.value })}
                  />
                </>
              )}
            </CardBody>
          </Card>

          {/* ── Certificate + policy entries ──────────────────────── */}
          <div className="grid gap-6 md:grid-cols-2">
            <Card>
              <CardHeader
                title={
                  <span className="flex items-center gap-2">
                    <Certificate weight="duotone" className="h-4 w-4" />
                    {t('pages.virtualSites.sections.certificate')}
                  </span>
                }
              />
              <CardBody className="flex flex-col gap-3">
                {editing ? (
                  <p className="text-[13px] text-fg-subtle">
                    {conflictSsl
                      ? t('pages.virtualSites.certificateMissing')
                      : ssl?.domain
                        ? t('pages.virtualSites.certificateDomain', { domain: ssl.domain })
                        : t('pages.virtualSites.certificateUnknown')}
                    {ssl?.expires_at && (
                      <span className="block text-xs">
                        {t('pages.virtualSites.certificateExpires', {
                          date: formatDateTime(ssl.expires_at),
                        })}
                      </span>
                    )}
                  </p>
                ) : (
                  <p className="text-[13px] text-fg-subtle">
                    {t('pages.virtualSites.certificateAfterSave')}
                  </p>
                )}
                <div>
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() =>
                      navigate(
                        editing
                          ? `/sites/${siteId}/ssl?virtual_site_id=${vsId}`
                          : `/sites/${siteId}/ssl`,
                      )
                    }
                  >
                    {t('pages.virtualSites.certificateManage')}
                  </Button>
                </div>
              </CardBody>
            </Card>

            <Card>
              <CardHeader
                title={
                  <span className="flex items-center gap-2">
                    <ShieldCheck weight="duotone" className="h-4 w-4" />
                    {t('pages.virtualSites.sections.policies')}
                  </span>
                }
              />
              <CardBody className="flex flex-col gap-2">
                <p className="text-[13px] text-fg-subtle">
                  {editing
                    ? t('pages.virtualSites.policiesHint')
                    : t('pages.virtualSites.policiesAfterSave')}
                </p>
                {editing && (
                  <div className="flex flex-wrap gap-2">
                    {[
                      { to: `security/protection`, label: t('nav.securityProtection') },
                      { to: `security/rate-limiting`, label: t('nav.securityRateLimiting') },
                      { to: `security/bot`, label: t('nav.securityBot') },
                      { to: `security/access`, label: t('nav.securityAccess') },
                      { to: `caching`, label: t('nav.caching') },
                    ].map((item) => (
                      <Link
                        key={item.to}
                        to={`/sites/${siteId}/${item.to}?virtual_site_id=${vsId}`}
                        className="rounded-md border border-line px-2.5 py-1 text-xs font-medium text-fg transition-colors hover:border-focus hover:text-link"
                      >
                        {item.label}
                      </Link>
                    ))}
                  </div>
                )}
              </CardBody>
            </Card>
          </div>

          {canWrite && (
            <div className="flex justify-end">
              <Button variant="primary" loading={save.isPending} onClick={submit}>
                {t('common.save')}
              </Button>
            </div>
          )}
        </div>

        {/* ── Right: match simulator ───────────────────────────────── */}
        <aside className="self-start xl:sticky xl:top-4">
          <SimulatorPanel
            siteId={siteId}
            defaultHost={
              form.hosts.find((h) => h.type === 'exact')?.value ||
              form.hosts.find((h) => h.type === 'wildcard')?.value ||
              ''
            }
          />
          <p className="mt-2 flex items-start gap-1.5 px-1 text-xs text-fg-subtle">
            <Globe weight="duotone" className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            {t('pages.simulator.hint')}
          </p>
        </aside>
      </div>

      {routeDialog && (
        <VirtualSiteRouteDialog
          initial={routeDialog.mode === 'edit' ? routeDialog.route : null}
          pools={pools}
          ipGroups={ipGroups}
          onClose={() => setRouteDialog(null)}
          onSubmit={applyRoute}
        />
      )}

      {pendingDeleteRoute && (
        <div
          role="dialog"
          aria-modal="true"
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
        >
          <div
            className="absolute inset-0 bg-overlay"
            aria-hidden
            onClick={() => setPendingDeleteRoute(null)}
          />
          <div className="relative z-10 flex w-full max-w-sm flex-col gap-3 rounded-xl border border-line bg-elevated px-5 py-4 shadow-lg">
            <h2 className="text-base font-semibold text-fg-strong">
              {t('pages.virtualSites.route.deleteTitle')}
            </h2>
            <p className="text-[13px] text-fg-subtle">
              {t('pages.virtualSites.route.deleteDescription')}
            </p>
            <p className="pw-mono rounded-md border border-line bg-recessed px-3 py-2 text-[13px] text-fg-strong">
              {pendingDeleteRoute.name} — {pendingDeleteRoute.path}
            </p>
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={() => setPendingDeleteRoute(null)}>
                {t('common.cancel')}
              </Button>
              <Button
                variant="danger"
                onClick={() => {
                  setRoutes((list) => list.filter((r) => r.id !== pendingDeleteRoute.id))
                  setPendingDeleteRoute(null)
                }}
              >
                {t('common.delete')}
              </Button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
