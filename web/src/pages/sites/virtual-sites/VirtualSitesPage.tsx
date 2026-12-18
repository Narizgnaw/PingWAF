import { useMemo, useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowClockwise,
  ArrowDown,
  ArrowUp,
  CopySimple,
  DotsSixVertical,
  PencilSimple,
  Plus,
  Trash,
  Warning,
} from '@phosphor-icons/react'
import { PageHeader } from '@/components/PageHeader'
import { Card, CardBody } from '@/components/ui/Card'
import { Button } from '@/components/ui/Button'
import { Badge } from '@/components/ui/Badge'
import { Input } from '@/components/ui/Input'
import { Switch } from '@/components/ui/Switch'
import { Dialog } from '@/components/ui/Dialog'
import { ConfirmDialog } from '@/components/ui/ConfirmDialog'
import { EmptyState } from '@/components/ui/EmptyState'
import { SkeletonRows } from '@/components/ui/Skeleton'
import { useToast } from '@/components/ui/Toast'
import { ErrorState } from '@/components/ErrorState'
import { sitesApi, siteKeys } from '@/api/sites'
import { virtualSitesApi, virtualSiteKeys } from '@/api/virtualSites'
import { errorMessage } from '@/api/errors'
import { useCanWrite, useSiteDetail } from '@/hooks'
import { hostConflicts, matchChips } from '@/lib/portSites'
import type { UpdateVirtualSiteRequest, UpstreamPool, VirtualSite } from '@/api/types'

/**
 * 站点详情 →「虚拟站点」页签.
 *
 * Lists the virtual sites of one port site in match order, with drag /
 * up-down reordering, default/fallback marker, match-condition chips, default
 * pool, enable switch, clone and delete. The default virtual site is pinned at
 * the bottom and cannot be dragged above others.
 */
export function VirtualSitesPage() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const toast = useToast()
  const queryClient = useQueryClient()
  const canWrite = useCanWrite()
  const { siteId = '' } = useParams<{ siteId: string }>()

  const listQuery = useQuery({
    queryKey: virtualSiteKeys.list(siteId),
    queryFn: async () => {
      const res = await virtualSitesApi.list(siteId)
      return Array.isArray(res) ? (res as VirtualSite[]) : (res?.items ?? [])
    },
    enabled: Boolean(siteId),
  })

  const poolsQuery = useQuery({
    queryKey: siteKeys.pools(siteId),
    queryFn: () => sitesApi.listPools(siteId),
    enabled: Boolean(siteId),
    retry: false,
  })

  const siteQuery = useSiteDetail(siteId)

  const vsites = useMemo(() => {
    const items = [...(listQuery.data ?? [])]
    // Non-defaults keep the server order (priority DESC); default is pinned last.
    return [...items.filter((v) => !v.is_default), ...items.filter((v) => v.is_default)]
  }, [listQuery.data])

  const poolById = useMemo(() => {
    const map = new Map<string, UpstreamPool>()
    for (const pool of poolsQuery.data ?? []) map.set(pool.id, pool)
    return map
  }, [poolsQuery.data])

  const conflicts = useMemo(() => hostConflicts(vsites), [vsites])

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: virtualSiteKeys.all })
    void queryClient.invalidateQueries({ queryKey: siteKeys.all })
  }

  const reorder = useMutation({
    mutationFn: ({ order }: { order: string[]; next: VirtualSite[] }) =>
      virtualSitesApi.reorder(siteId, order),
    onSuccess: (_data, vars) => {
      queryClient.setQueryData(virtualSiteKeys.list(siteId), vars.next)
      invalidate()
    },
    onError: (err) => {
      toast.error(t('pages.virtualSites.reorderFailed'), errorMessage(err))
      invalidate()
    },
    meta: { silentToast: true },
  })

  const updateVsite = useMutation({
    mutationFn: ({ id, data }: { id: string; data: UpdateVirtualSiteRequest }) =>
      virtualSitesApi.update(siteId, id, data),
    onSuccess: () => invalidate(),
    onError: (err) => toast.error(t('pages.virtualSites.updateFailed'), errorMessage(err)),
  })

  const deleteVsite = useMutation({
    mutationFn: (id: string) => virtualSitesApi.delete(siteId, id),
    onSuccess: () => {
      toast.success(t('pages.virtualSites.deleted'))
      setPendingDelete(null)
      invalidate()
    },
    onError: (err) => toast.error(t('pages.virtualSites.deleteFailed'), errorMessage(err)),
  })

  const cloneVsite = useMutation({
    mutationFn: ({ id, name }: { id: string; name: string }) =>
      virtualSitesApi.clone(siteId, id, name),
    onSuccess: (created) => {
      toast.success(t('pages.virtualSites.cloned'), created?.name)
      setCloneTarget(null)
      setCloneName('')
      invalidate()
    },
    onError: (err) => toast.error(t('pages.virtualSites.cloneFailed'), errorMessage(err)),
  })

  const [pendingDelete, setPendingDelete] = useState<VirtualSite | null>(null)
  const [cloneTarget, setCloneTarget] = useState<VirtualSite | null>(null)
  const [cloneName, setCloneName] = useState('')
  const [dragId, setDragId] = useState<string | null>(null)
  const [overId, setOverId] = useState<string | null>(null)

  const commitOrder = (next: VirtualSite[]) => {
    const order = next.map((v) => v.id)
    reorder.mutate({ order, next })
  }

  const moveBy = (id: string, delta: -1 | 1) => {
    const movable = vsites.filter((v) => !v.is_default)
    const index = movable.findIndex((v) => v.id === id)
    if (index < 0) return
    const target = index + delta
    if (target < 0 || target >= movable.length) return
    const nextMovable = [...movable]
    ;[nextMovable[index], nextMovable[target]] = [nextMovable[target], nextMovable[index]]
    commitOrder([...nextMovable, ...vsites.filter((v) => v.is_default)])
  }

  const dropOn = (targetId: string) => {
    setOverId(null)
    if (!dragId || dragId === targetId) return setDragId(null)
    const dragged = vsites.find((v) => v.id === dragId)
    const target = vsites.find((v) => v.id === targetId)
    setDragId(null)
    if (!dragged || !target || dragged.is_default || target.is_default) return
    const movable = vsites.filter((v) => !v.is_default)
    const from = movable.findIndex((v) => v.id === dragId)
    const to = movable.findIndex((v) => v.id === targetId)
    if (from < 0 || to < 0) return
    const nextMovable = [...movable]
    const [item] = nextMovable.splice(from, 1)
    nextMovable.splice(to, 0, item)
    commitOrder([...nextMovable, ...vsites.filter((v) => v.is_default)])
  }

  const unmatched = siteQuery.data?.site.unmatched_action || 'not_found'

  return (
    <div className="animate-slide-up">
      <PageHeader
        title={t('pages.virtualSites.title')}
        description={t('pages.virtualSites.description')}
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              loading={listQuery.isFetching}
              icon={<ArrowClockwise weight="duotone" className="h-4 w-4" />}
              onClick={() => {
                void listQuery.refetch()
                void poolsQuery.refetch()
              }}
            >
              {t('common.refresh')}
            </Button>
            {canWrite && (
              <Button
                variant="primary"
                icon={<Plus weight="bold" className="h-4 w-4" />}
                onClick={() => navigate(`/sites/${siteId}/virtual-sites/new`)}
              >
                {t('pages.virtualSites.add')}
              </Button>
            )}
          </div>
        }
      />

      <div className="mb-4 flex flex-wrap items-center gap-2 rounded-md border border-line bg-recessed/40 px-3 py-2 text-[13px] text-fg-subtle">
        <span>
          {t('pages.virtualSites.unmatchedHint', {
            action: t(`pages.portSites.unmatched.${unmatched}`, unmatched),
          })}
        </span>
        <Link
          to={`/sites/${siteId}/settings`}
          className="font-medium text-link hover:underline"
        >
          {t('pages.virtualSites.changeUnmatched')}
        </Link>
      </div>

      {listQuery.isError && !listQuery.data ? (
        <ErrorState
          error={listQuery.error}
          onRetry={() => listQuery.refetch()}
          retrying={listQuery.isFetching}
        />
      ) : (
        <Card>
          <CardBody className="p-0">
            {listQuery.isPending ? (
              <SkeletonRows rows={4} columns={4} />
            ) : vsites.length === 0 ? (
              <EmptyState
                className="py-14"
                icon={<DotsSixVertical weight="duotone" className="h-8 w-8" />}
                title={t('pages.virtualSites.emptyTitle')}
                description={t('pages.virtualSites.emptyDescription')}
                action={
                  canWrite ? (
                    <Button
                      variant="primary"
                      icon={<Plus weight="bold" className="h-4 w-4" />}
                      onClick={() => navigate(`/sites/${siteId}/virtual-sites/new`)}
                    >
                      {t('pages.virtualSites.add')}
                    </Button>
                  ) : undefined
                }
              />
            ) : (
              <ul className="divide-y divide-line">
                {vsites.map((vsite, index) => {
                  const conflictHosts = conflicts.get(vsite.id) ?? []
                  const chips = matchChips(vsite)
                  const pool = vsite.default_pool_id ? poolById.get(vsite.default_pool_id) : null
                  const movableIndex = vsites.filter((v) => !v.is_default).findIndex((v) => v.id === vsite.id)
                  const movableCount = vsites.filter((v) => !v.is_default).length
                  return (
                    <li
                      key={vsite.id}
                      draggable={canWrite && !vsite.is_default}
                      onDragStart={() => setDragId(vsite.id)}
                      onDragEnd={() => {
                        setDragId(null)
                        setOverId(null)
                      }}
                      onDragOver={(e) => {
                        if (vsite.is_default) return
                        e.preventDefault()
                        setOverId(vsite.id)
                      }}
                      onDragLeave={() => setOverId((id) => (id === vsite.id ? null : id))}
                      onDrop={(e) => {
                        e.preventDefault()
                        dropOn(vsite.id)
                      }}
                      className={
                        'flex flex-col gap-3 px-4 py-3 transition-colors md:flex-row md:items-start ' +
                        (overId === vsite.id ? 'bg-brand-soft/40 ' : '') +
                        (dragId === vsite.id ? 'opacity-60 ' : '')
                      }
                    >
                      <div className="flex min-w-0 flex-1 items-start gap-3">
                        <span
                          className={
                            'mt-0.5 flex h-8 w-6 shrink-0 items-center justify-center ' +
                            (canWrite && !vsite.is_default
                              ? 'cursor-grab text-fg-subtle hover:text-fg'
                              : 'text-fg-subtle/30')
                          }
                          title={
                            vsite.is_default
                              ? t('pages.virtualSites.defaultPinned')
                              : t('pages.virtualSites.dragHint')
                          }
                        >
                          <DotsSixVertical weight="bold" className="h-4 w-4" />
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <button
                              type="button"
                              className="truncate text-sm font-medium text-fg-strong hover:text-link"
                              onClick={() =>
                                navigate(`/sites/${siteId}/virtual-sites/${vsite.id}`)
                              }
                            >
                              {vsite.name}
                            </button>
                            {vsite.is_default && (
                              <Badge tone="brand" size="sm">
                                {t('pages.virtualSites.defaultBadge')}
                              </Badge>
                            )}
                            {!vsite.enabled && (
                              <Badge tone="neutral" size="sm">
                                {t('common.disabled')}
                              </Badge>
                            )}
                            {conflictHosts.length > 0 && (
                              <span
                                className="inline-flex items-center gap-1 text-xs text-fg-warning"
                                title={t('pages.virtualSites.conflictHint', {
                                  hosts: conflictHosts.join(', '),
                                })}
                              >
                                <Warning weight="duotone" className="h-3.5 w-3.5" />
                                {t('pages.virtualSites.conflictBadge')}
                              </span>
                            )}
                          </div>
                          {vsite.remark && (
                            <p className="mt-0.5 truncate text-xs text-fg-subtle">{vsite.remark}</p>
                          )}
                          <div className="mt-1.5 flex flex-wrap gap-1">
                            {chips.map((chip) => (
                              <Badge
                                key={chip.key}
                                tone={chip.kind === 'host' ? 'info' : 'neutral'}
                                size="sm"
                                className="pw-mono max-w-full truncate"
                              >
                                {chip.text}
                              </Badge>
                            ))}
                          </div>
                          <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-fg-subtle">
                            <span>
                              {t('pages.virtualSites.defaultPool')}:{' '}
                              {pool ? (
                                <span className="text-fg">{pool.name}</span>
                              ) : vsite.default_pool_id ? (
                                <span className="text-fg-danger">
                                  {t('pages.basic.missingPool')}
                                </span>
                              ) : (
                                '—'
                              )}
                            </span>
                            {typeof vsite.route_count === 'number' && (
                              <span>
                                {t('pages.virtualSites.routesCount', { count: vsite.route_count })}
                              </span>
                            )}
                          </div>
                        </div>
                      </div>

                      <div className="flex shrink-0 flex-wrap items-center gap-2 md:justify-end">
                        {canWrite ? (
                          <PriorityInput
                            value={vsite.priority}
                            disabled={vsite.is_default || updateVsite.isPending}
                            label={`${t('common.priority')}: ${vsite.name}`}
                            onChange={(priority) =>
                              updateVsite.mutate({ id: vsite.id, data: { priority } })
                            }
                          />
                        ) : (
                          <span className="text-xs tabular-nums text-fg-subtle">
                            {t('common.priority')}: {vsite.priority}
                          </span>
                        )}
                        <Switch
                          size="sm"
                          checked={vsite.enabled}
                          disabled={!canWrite || updateVsite.isPending}
                          aria-label={`${t('common.enabled')}: ${vsite.name}`}
                          onCheckedChange={(enabled) =>
                            updateVsite.mutate({ id: vsite.id, data: { enabled } })
                          }
                        />
                        {canWrite && (
                          <>
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label={t('pages.virtualSites.moveUp')}
                              disabled={vsite.is_default || movableIndex <= 0 || reorder.isPending}
                              onClick={() => moveBy(vsite.id, -1)}
                              icon={<ArrowUp weight="bold" className="h-4 w-4" />}
                            />
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label={t('pages.virtualSites.moveDown')}
                              disabled={
                                vsite.is_default ||
                                movableIndex < 0 ||
                                movableIndex >= movableCount - 1 ||
                                reorder.isPending
                              }
                              onClick={() => moveBy(vsite.id, 1)}
                              icon={<ArrowDown weight="bold" className="h-4 w-4" />}
                            />
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label={t('common.edit')}
                              onClick={() =>
                                navigate(`/sites/${siteId}/virtual-sites/${vsite.id}`)
                              }
                              icon={<PencilSimple weight="duotone" className="h-4 w-4" />}
                            />
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label={t('pages.virtualSites.clone')}
                              onClick={() => {
                                setCloneTarget(vsite)
                                setCloneName(
                                  `${vsite.name} ${t('pages.sites.cloneNameSuffix', 'copy')}`,
                                )
                              }}
                              icon={<CopySimple weight="duotone" className="h-4 w-4" />}
                            />
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label={t('common.delete')}
                              className="hover:text-fg-danger"
                              onClick={() => setPendingDelete(vsite)}
                              icon={<Trash weight="duotone" className="h-4 w-4" />}
                            />
                          </>
                        )}
                        <span className="hidden w-6 text-right text-[11px] tabular-nums text-fg-subtle/60 lg:block">
                          {index + 1}
                        </span>
                      </div>
                    </li>
                  )
                })}
              </ul>
            )}
          </CardBody>
        </Card>
      )}

      <ConfirmDialog
        open={pendingDelete !== null}
        onClose={() => setPendingDelete(null)}
        onConfirm={() => pendingDelete && deleteVsite.mutate(pendingDelete.id)}
        title={t('pages.virtualSites.deleteTitle')}
        description={t('pages.virtualSites.deleteDescription')}
        confirmLabel={t('common.delete')}
        loading={deleteVsite.isPending}
      >
        {pendingDelete && (
          <div className="rounded-md border border-line bg-recessed px-3 py-2">
            <p className="text-[13px] font-medium text-fg-strong">{pendingDelete.name}</p>
          </div>
        )}
      </ConfirmDialog>

      <Dialog
        open={cloneTarget !== null}
        onClose={() => setCloneTarget(null)}
        title={t('pages.virtualSites.cloneTitle')}
        description={t('pages.virtualSites.cloneDescription')}
        size="sm"
        footer={
          <>
            <Button variant="ghost" onClick={() => setCloneTarget(null)}>
              {t('common.cancel')}
            </Button>
            <Button
              variant="primary"
              loading={cloneVsite.isPending}
              disabled={!cloneName.trim()}
              onClick={() =>
                cloneTarget &&
                cloneVsite.mutate({ id: cloneTarget.id, name: cloneName.trim() })
              }
            >
              {t('pages.virtualSites.clone')}
            </Button>
          </>
        }
      >
        {cloneTarget && (
          <div className="flex flex-col gap-3">
            <p className="text-[13px] text-fg-subtle">
              {t('pages.virtualSites.cloneFrom', { name: cloneTarget.name })}
            </p>
            <Input
              label={t('common.name')}
              value={cloneName}
              autoFocus
              onChange={(e) => setCloneName(e.target.value)}
            />
          </div>
        )}
      </Dialog>
    </div>
  )
}

/**
 * Inline priority editor: commits on blur/Enter when the value is a valid
 * integer in 0..1,000,000 and actually changed.
 */
function PriorityInput({
  value,
  disabled,
  label,
  onChange,
}: {
  value: number
  disabled?: boolean
  label: string
  onChange: (next: number) => void
}) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState(String(value))
  const [lastValue, setLastValue] = useState(value)
  if (value !== lastValue) {
    setLastValue(value)
    setDraft(String(value))
  }
  const commit = () => {
    const parsed = Number(draft)
    if (Number.isInteger(parsed) && parsed >= 0 && parsed <= 1000000) {
      if (parsed !== value) onChange(parsed)
    } else {
      setDraft(String(value))
    }
  }
  return (
    <label className="flex items-center gap-2 text-xs text-fg-subtle">
      <span>{t('common.priority')}</span>
      <div className="w-[88px]">
        <Input
          type="number"
          min={0}
          max={1000000}
          value={draft}
          disabled={disabled}
          aria-label={label}
          className="h-8 px-2 text-xs"
          onChange={(e) => setDraft(e.target.value)}
          onBlur={commit}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.currentTarget.blur()
            }
          }}
        />
      </div>
    </label>
  )
}
