import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { ArrowSquareOut } from '@phosphor-icons/react'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Switch } from '@/components/ui/Switch'
import { Skeleton } from '@/components/ui/Skeleton'
import { useToast } from '@/components/ui/Toast'
import { ErrorState } from '@/components/ErrorState'
import { sitesApi, siteKeys } from '@/api/sites'
import { virtualSitesApi, virtualSiteKeys } from '@/api/virtualSites'
import { localizedErrorMessage } from '@/lib/errorMessages'
import { useCanWrite } from '@/hooks'
import { HostPatternEditor } from '@/pages/sites/virtual-sites/HostPatternEditor'
import { ConditionListEditor } from '@/pages/sites/virtual-sites/ConditionListEditor'
import type {
  HostPattern,
  MatchCondition,
  UpdateVirtualSiteRequest,
  UpstreamPool,
  VirtualSite,
} from '@/api/types'

interface VsFormState {
  name: string
  remark: string
  priority: string
  enabled: boolean
  isDefault: boolean
  defaultPoolId: string
  hosts: HostPattern[]
  matchHeaders: MatchCondition[]
  matchQuery: MatchCondition[]
  matchCookies: MatchCondition[]
}

interface DialogErrors {
  name?: string
  hosts?: string
  top?: string
}

function initialForm(vsite: VirtualSite): VsFormState {
  return {
    name: vsite.name ?? '',
    remark: vsite.remark ?? '',
    priority: String(vsite.priority ?? 100),
    enabled: vsite.enabled ?? true,
    isDefault: vsite.is_default ?? false,
    defaultPoolId: vsite.default_pool_id ?? '',
    hosts: (vsite.hosts ?? []).map((h) => ({ ...h })),
    matchHeaders: (vsite.match_headers ?? []).map((c) => ({ ...c })),
    matchQuery: (vsite.match_query ?? []).map((c) => ({ ...c })),
    matchCookies: (vsite.match_cookies ?? []).map((c) => ({ ...c })),
  }
}

function cleanConditions(list: MatchCondition[]): MatchCondition[] {
  return list
    .filter((c) => c.name.trim())
    .map((c) => ({
      name: c.name.trim(),
      op: c.op || 'equals',
      value: c.op === 'exists' ? null : (c.value ?? ''),
      case_sensitive: Boolean(c.case_sensitive),
    }))
}

/**
 * Virtual-site settings dialog opened from the site tree. Loads the latest
 * virtual site and the site's upstream pools, edits the match conditions and
 * saves through `PUT /sites/{siteId}/virtual-sites/{vsiteId}`, preserving
 * fields that are not shown here (methods, IP ranges, static page, settings).
 */
export function VirtualSiteSettingsDialog({
  open,
  siteId,
  vsiteId,
  onClose,
  onSaved,
}: {
  open: boolean
  siteId: string
  vsiteId: string
  onClose: () => void
  onSaved: () => void
}) {
  if (!open || !siteId || !vsiteId) return null
  return (
    <VirtualSiteSettingsDialogInner
      siteId={siteId}
      vsiteId={vsiteId}
      onClose={onClose}
      onSaved={onSaved}
    />
  )
}

function VirtualSiteSettingsDialogInner({
  siteId,
  vsiteId,
  onClose,
  onSaved,
}: {
  siteId: string
  vsiteId: string
  onClose: () => void
  onSaved: () => void
}) {
  const { t } = useTranslation()
  const vsiteQuery = useQuery({
    queryKey: virtualSiteKeys.detail(siteId, vsiteId),
    queryFn: () => virtualSitesApi.get(siteId, vsiteId),
  })
  const poolsQuery = useQuery({
    queryKey: siteKeys.pools(siteId),
    queryFn: () => sitesApi.listPools(siteId),
    retry: false,
  })

  if (vsiteQuery.isPending) {
    return (
      <Dialog
        open
        onClose={onClose}
        title={t('pages.siteTree.virtualSiteSettingsTitle')}
        description={t('pages.siteTree.virtualSiteSettingsDescription')}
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

  if (vsiteQuery.isError || !vsiteQuery.data) {
    return (
      <Dialog
        open
        onClose={onClose}
        title={t('pages.siteTree.virtualSiteSettingsTitle')}
        description={t('pages.siteTree.virtualSiteSettingsDescription')}
        size="lg"
        footer={
          <Button variant="ghost" onClick={onClose}>
            {t('common.close')}
          </Button>
        }
      >
        <ErrorState
          error={vsiteQuery.error}
          title={t('pages.siteTree.vsDetailLoadFailed')}
          onRetry={() => vsiteQuery.refetch()}
          retrying={vsiteQuery.isFetching}
        />
      </Dialog>
    )
  }

  return (
    <VirtualSiteSettingsForm
      key={vsiteQuery.data.id}
      siteId={siteId}
      vsite={vsiteQuery.data}
      pools={poolsQuery.data ?? []}
      onClose={onClose}
      onSaved={onSaved}
    />
  )
}

function VirtualSiteSettingsForm({
  siteId,
  vsite,
  pools,
  onClose,
  onSaved,
}: {
  siteId: string
  vsite: VirtualSite
  pools: UpstreamPool[]
  onClose: () => void
  onSaved: () => void
}) {
  const { t } = useTranslation()
  const toast = useToast()
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const canWrite = useCanWrite()

  const [form, setForm] = useState<VsFormState>(() => initialForm(vsite))
  const [errors, setErrors] = useState<DialogErrors>({})

  const patch = (next: Partial<VsFormState>) => setForm((prev) => ({ ...prev, ...next }))

  const setDefault = (checked: boolean) => {
    if (checked) {
      patch({
        isDefault: true,
        priority: '0',
        hosts: [],
        matchHeaders: [],
        matchQuery: [],
        matchCookies: [],
      })
    } else {
      patch({ isDefault: false })
    }
  }

  const save = useMutation({
    mutationFn: (data: UpdateVirtualSiteRequest) =>
      virtualSitesApi.update(siteId, vsite.id, data),
    onSuccess: () => {
      toast.success(t('pages.siteTree.savedVirtualSite'), form.name.trim())
      void queryClient.invalidateQueries({ queryKey: virtualSiteKeys.all })
      void queryClient.invalidateQueries({ queryKey: siteKeys.all })
      onSaved()
      onClose()
    },
    onError: (err) => {
      setErrors((prev) => ({
        ...prev,
        top: localizedErrorMessage(err, t('pages.siteTree.saveVirtualSiteFailed')),
      }))
    },
    meta: { silentToast: true },
  })

  const submit = () => {
    const next: DialogErrors = {}
    const trimmedName = form.name.trim()
    if (!trimmedName) next.name = t('pages.siteTree.vsNameRequired')

    let priority = 0
    if (!form.isDefault) {
      const raw = form.priority.trim() === '' ? '100' : form.priority.trim()
      const parsed = Number(raw)
      if (!Number.isInteger(parsed) || parsed < 0 || parsed > 1000000) {
        next.top = t('pages.siteTree.priorityInvalid')
      } else {
        priority = parsed
      }
    }

    let hostError = ''
    for (const host of form.hosts) {
      if (host.type !== 'any' && !(host.value ?? '').trim()) {
        hostError = t('pages.siteTree.hostValueRequired')
        break
      }
    }
    if (hostError) next.hosts = hostError

    if (!next.top) {
      for (const cond of [...form.matchHeaders, ...form.matchQuery, ...form.matchCookies]) {
        if (!cond.name.trim()) {
          next.top = t('pages.siteTree.conditionNameRequired')
          break
        }
        if (cond.op === 'equals' && (cond.value ?? '') === '') {
          next.top = t('pages.siteTree.conditionValueRequired')
          break
        }
      }
    }

    setErrors(next)
    if (Object.values(next).some(Boolean)) return

    const payload: UpdateVirtualSiteRequest = {
      name: trimmedName,
      remark: form.remark.trim() || null,
      enabled: form.enabled,
      priority: form.isDefault ? 0 : priority,
      is_default: form.isDefault,
      hosts: form.isDefault
        ? []
        : form.hosts
            .filter((h) => h.type === 'any' || (h.value ?? '').trim())
            .map((h) => ({
              type: h.type || 'exact',
              value: h.type === 'any' ? '' : (h.value ?? '').trim(),
            })),
      match_headers: form.isDefault ? [] : cleanConditions(form.matchHeaders),
      match_query: form.isDefault ? [] : cleanConditions(form.matchQuery),
      match_cookies: form.isDefault ? [] : cleanConditions(form.matchCookies),
      match_methods: form.isDefault ? [] : [...(vsite.match_methods ?? [])],
      match_ip_ranges: form.isDefault ? [] : [...(vsite.match_ip_ranges ?? [])],
      default_pool_id: form.defaultPoolId || null,
      static_site: vsite.static_site ?? {},
      settings: vsite.settings ?? {},
    }
    save.mutate(payload)
  }

  const close = () => {
    if (save.isPending) return
    onClose()
  }

  const openFullEditor = () => {
    onClose()
    navigate(`/sites/${siteId}/virtual-sites/${vsite.id}`)
  }

  const poolOptions = [
    { value: '', label: t('pages.siteTree.poolNone') },
    ...pools.map((pool) => ({ value: pool.id, label: pool.name })),
  ]
  if (form.defaultPoolId && !pools.some((pool) => pool.id === form.defaultPoolId)) {
    poolOptions.push({
      value: form.defaultPoolId,
      label: form.defaultPoolId.slice(0, 8),
    })
  }

  const matchingDisabled = form.isDefault || !canWrite

  return (
    <Dialog
      open
      onClose={close}
      title={t('pages.siteTree.virtualSiteSettingsTitle')}
      description={t('pages.siteTree.virtualSiteSettingsDescription')}
      size="lg"
      footer={
        <div className="flex w-full flex-wrap items-center justify-between gap-2">
          <Button
            variant="ghost"
            size="sm"
            icon={<ArrowSquareOut weight="duotone" className="h-4 w-4" />}
            onClick={openFullEditor}
          >
            {t('pages.siteTree.openFullVirtualSite')}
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

        <div className="grid gap-3 sm:grid-cols-2">
          <Input
            label={t('pages.siteTree.vsName')}
            value={form.name}
            disabled={!canWrite}
            error={errors.name}
            required
            autoFocus
            onChange={(e) => patch({ name: e.target.value })}
          />
          <Input
            label={t('pages.siteTree.remark')}
            value={form.remark}
            disabled={!canWrite}
            onChange={(e) => patch({ remark: e.target.value })}
          />
        </div>

        <div className="grid items-start gap-3 sm:grid-cols-[160px_1fr_1fr]">
          <Input
            type="number"
            min={0}
            max={1000000}
            label={t('pages.siteTree.priorityLabel')}
            value={form.priority}
            disabled={matchingDisabled}
            onChange={(e) => patch({ priority: e.target.value })}
          />
          <Switch
            checked={form.enabled}
            disabled={!canWrite}
            onCheckedChange={(enabled) => patch({ enabled })}
            label={t('pages.siteTree.enabled')}
            description={t('pages.siteTree.enabledHint')}
          />
          <Switch
            checked={form.isDefault}
            disabled={!canWrite}
            onCheckedChange={setDefault}
            label={t('pages.siteTree.isDefault')}
            description={t('pages.siteTree.isDefaultHint')}
          />
        </div>

        <Select
          label={t('pages.siteTree.defaultPoolLabel')}
          hint={t('pages.siteTree.defaultPoolHint')}
          value={form.defaultPoolId}
          disabled={!canWrite}
          options={poolOptions}
          onChange={(e) => patch({ defaultPoolId: e.target.value })}
        />

        {form.isDefault && (
          <p className="rounded-md border border-line bg-recessed/40 px-3 py-2 text-xs text-fg-subtle">
            {t('pages.siteTree.defaultNoConditions')}
          </p>
        )}

        <div className="flex flex-col gap-2">
          <HostPatternEditor
            hosts={form.hosts}
            disabled={matchingDisabled}
            onChange={(hosts) => patch({ hosts })}
          />
          {errors.hosts && (
            <p role="alert" className="text-xs text-fg-danger">
              {errors.hosts}
            </p>
          )}
        </div>

        <div className="flex flex-col gap-4 rounded-md border border-line bg-recessed/20 p-3">
          <ConditionListEditor
            label={t('pages.siteTree.headersLabel')}
            list={form.matchHeaders}
            disabled={matchingDisabled}
            onChange={(matchHeaders) => patch({ matchHeaders })}
          />
          <ConditionListEditor
            label={t('pages.siteTree.queryLabel')}
            list={form.matchQuery}
            disabled={matchingDisabled}
            onChange={(matchQuery) => patch({ matchQuery })}
          />
          <ConditionListEditor
            label={t('pages.siteTree.cookiesLabel')}
            list={form.matchCookies}
            disabled={matchingDisabled}
            onChange={(matchCookies) => patch({ matchCookies })}
          />
          <p className="text-xs leading-relaxed text-fg-subtle">
            {t('pages.siteTree.conditionHint')}
          </p>
        </div>
      </div>
    </Dialog>
  )
}

export default VirtualSiteSettingsDialog
