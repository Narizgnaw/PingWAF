import { useMemo, useState } from 'react'
import { Link, useNavigate } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { useQueries, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowClockwise,
  ArrowSquareOut,
  CaretDown,
  MagnifyingGlass,
  PencilSimple,
  Plus,
  TreeStructure,
} from '@phosphor-icons/react'
import { PageHeader } from '@/components/PageHeader'
import { Card, CardBody, CardHeader } from '@/components/ui/Card'
import { Badge, type BadgeTone } from '@/components/ui/Badge'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { EmptyState } from '@/components/ui/EmptyState'
import { Skeleton } from '@/components/ui/Skeleton'
import { ErrorState } from '@/components/ErrorState'
import { ListenerStateBadge } from '@/components/sites/ListenerStateBadge'
import { SiteSettingsDialog } from '@/components/sites/SiteSettingsDialog'
import { VirtualSiteSettingsDialog } from '@/components/sites/virtual-sites/VirtualSiteSettingsDialog'
import { sitesApi, siteKeys } from '@/api/sites'
import { cn } from '@/lib/utils'
import type {
  SiteTreeSite,
  SiteTreeVirtualSite,
  UpstreamPool,
} from '@/api/types'

const STATUS_TONES: Record<string, BadgeTone> = {
  active: 'success',
  paused: 'warning',
  pending: 'neutral',
}

function portLabel(port: { listen_addr?: string; listen_port?: number }): string {
  const addr = port.listen_addr || '0.0.0.0'
  const host = addr.includes(':') && !addr.startsWith('[') ? `[${addr}]` : addr
  return `${host}:${port.listen_port ?? ''}`
}

function hostSummary(hosts: SiteTreeVirtualSite['hosts'], emptyLabel: string): string {
  if (!hosts || hosts.length === 0) return emptyLabel
  return hosts
    .map((h) => (h.type === 'any' ? 'any' : `${h.type}: ${h.value ?? ''}`))
    .join(', ')
}

function portSearchText(site: SiteTreeSite): string {
  return (site.ports ?? [])
    .map(
      (port) =>
        `${portLabel(port)} ${port.listen_addr ?? ''} ${port.listen_port ?? ''} ${port.protocol ?? ''}`,
    )
    .join(' ')
    .toLowerCase()
}

function vsiteMatches(vsite: SiteTreeVirtualSite, q: string): boolean {
  return (
    vsite.name.toLowerCase().includes(q) ||
    (vsite.hosts ?? []).some(
      (host) =>
        (host.value ?? '').toLowerCase().includes(q) || host.type.toLowerCase().includes(q),
    )
  )
}

interface VisibleSite {
  site: SiteTreeSite
  vsites: SiteTreeVirtualSite[]
}

function filterTree(
  sites: SiteTreeSite[],
  q: string,
): { visible: VisibleSite[]; matchSiteCount: number; matchVsiteCount: number } {
  if (!q) {
    return {
      visible: sites.map((site) => ({ site, vsites: site.virtual_sites ?? [] })),
      matchSiteCount: 0,
      matchVsiteCount: 0,
    }
  }
  const visible: VisibleSite[] = []
  let matchSiteCount = 0
  let matchVsiteCount = 0
  for (const site of sites) {
    const allVsites = site.virtual_sites ?? []
    const matchingVsites = allVsites.filter((vsite) => vsiteMatches(vsite, q))
    const siteSelf = site.name.toLowerCase().includes(q) || portSearchText(site).includes(q)
    if (!siteSelf && matchingVsites.length === 0) continue
    matchSiteCount += 1
    matchVsiteCount += matchingVsites.length
    visible.push({ site, vsites: siteSelf ? allVsites : matchingVsites })
  }
  return { visible, matchSiteCount, matchVsiteCount }
}

/**
 * Site tree: one screen showing every local site (ports, protocol, status)
 * and its virtual sites. Each node opens its settings dialog; search filters
 * by site name, port, virtual-site name and host and auto-expands matches.
 */
export function SiteTreePage() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const queryClient = useQueryClient()

  const [query, setQuery] = useState('')
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set())
  const [editSite, setEditSite] = useState<SiteTreeSite | null>(null)
  const [editVsite, setEditVsite] = useState<{ siteId: string; vsiteId: string } | null>(null)

  const treeQuery = useQuery({
    queryKey: siteKeys.tree,
    queryFn: () => sitesApi.getSiteTree(),
  })
  const sites = useMemo(() => treeQuery.data?.sites ?? [], [treeQuery.data])

  const poolQueries = useQueries({
    queries: sites.map((site) => ({
      queryKey: siteKeys.pools(site.id),
      queryFn: () => sitesApi.listPools(site.id),
      enabled: Boolean(site.id),
      retry: false,
    })),
  })

  const poolNames = useMemo(() => {
    const bySite = new Map<string, Map<string, string>>()
    sites.forEach((site, index) => {
      const names = new Map<string, string>()
      const pools = (poolQueries[index]?.data ?? []) as UpstreamPool[]
      for (const pool of pools) names.set(pool.id, pool.name)
      bySite.set(site.id, names)
    })
    return bySite
  }, [sites, poolQueries])

  const q = query.trim().toLowerCase()
  const { visible, matchSiteCount, matchVsiteCount } = useMemo(
    () => filterTree(sites, q),
    [sites, q],
  )

  const totalPorts = sites.reduce((sum, site) => sum + (site.ports?.length ?? 0), 0)
  const totalVirtualSites = sites.reduce(
    (sum, site) => sum + (site.virtual_sites?.length ?? 0),
    0,
  )
  const allExpanded =
    sites.length === 0 || sites.every((site) => !collapsed.has(site.id))
  const isExpanded = (siteId: string) => (q ? true : !collapsed.has(siteId))

  const toggleSite = (siteId: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev)
      if (next.has(siteId)) next.delete(siteId)
      else next.add(siteId)
      return next
    })
  }

  const toggleAll = () => {
    if (allExpanded) setCollapsed(new Set(sites.map((site) => site.id)))
    else setCollapsed(new Set())
  }

  const refreshTree = () => {
    void queryClient.invalidateQueries({ queryKey: siteKeys.all })
  }

  if (treeQuery.isPending) {
    return (
      <div className="animate-slide-up">
        <PageHeader
          title={t('pages.siteTree.title')}
          description={t('pages.siteTree.description')}
        />
        <div className="flex flex-col gap-3">
          <Skeleton className="h-12 w-full rounded-lg" />
          <Skeleton className="h-40 w-full rounded-lg" />
        </div>
      </div>
    )
  }

  if (treeQuery.isError && !treeQuery.data) {
    return (
      <div className="animate-slide-up">
        <PageHeader
          title={t('pages.siteTree.title')}
          description={t('pages.siteTree.description')}
        />
        <ErrorState
          error={treeQuery.error}
          onRetry={() => treeQuery.refetch()}
          retrying={treeQuery.isFetching}
        />
      </div>
    )
  }

  const focusRing =
    'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/50 focus-visible:ring-offset-1 focus-visible:ring-offset-elevated'

  return (
    <div className="animate-slide-up">
      <PageHeader
        title={t('pages.siteTree.title')}
        description={t('pages.siteTree.description')}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="secondary"
              loading={treeQuery.isFetching}
              icon={<ArrowClockwise weight="duotone" className="h-4 w-4" />}
              onClick={() => void treeQuery.refetch()}
            >
              {t('common.refresh')}
            </Button>
            <Button variant="secondary" onClick={toggleAll} disabled={sites.length === 0}>
              {allExpanded ? t('pages.siteTree.collapseAll') : t('pages.siteTree.expandAll')}
            </Button>
            <Input
              containerClassName="w-full sm:w-64"
              aria-label={t('pages.siteTree.searchLabel')}
              placeholder={t('pages.siteTree.searchPlaceholder')}
              prefixIcon={<MagnifyingGlass weight="duotone" />}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
        }
      />

      <Card>
        <CardHeader
          title={
            <span className="flex items-center gap-2">
              <TreeStructure weight="duotone" className="h-5 w-5 text-brand" />
              {t('pages.siteTree.rootTitle')}
            </span>
          }
          action={
            <div className="flex flex-wrap items-center justify-end gap-1.5">
              <Badge tone="neutral" size="sm">
                {t('pages.siteTree.siteCount', { count: sites.length })}
              </Badge>
              <Badge tone="neutral" size="sm">
                {t('pages.siteTree.portCount', { count: totalPorts })}
              </Badge>
              <Badge tone="neutral" size="sm">
                {t('pages.siteTree.virtualSiteCount', { count: totalVirtualSites })}
              </Badge>
            </div>
          }
        />
        <CardBody className="flex flex-col gap-3">
          {q && (
            <p className="text-xs text-fg-subtle" role="status">
              {t('pages.siteTree.matchSummary', {
                sites: matchSiteCount,
                vsites: matchVsiteCount,
              })}
            </p>
          )}

          {sites.length === 0 ? (
            <EmptyState
              className="py-12"
              icon={<TreeStructure weight="duotone" className="h-7 w-7" />}
              title={t('pages.siteTree.emptyTitle')}
              description={t('pages.siteTree.emptyDescription')}
              action={
                <Button
                  variant="primary"
                  icon={<Plus weight="bold" className="h-4 w-4" />}
                  onClick={() => navigate('/sites')}
                >
                  {t('pages.siteTree.createSite')}
                </Button>
              }
            />
          ) : visible.length === 0 ? (
            <p role="status" className="py-8 text-center text-[13px] text-fg-subtle">
              {t('pages.siteTree.noMatches')}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {visible.map(({ site, vsites }) => {
                const expanded = isExpanded(site.id)
                const statusTone = STATUS_TONES[site.status] ?? 'neutral'
                const entries = poolNames.get(site.id)
                return (
                  <li key={site.id}>
                    <div className="rounded-lg border border-line bg-elevated">
                      <div className="flex flex-wrap items-start gap-2 px-3 py-2.5">
                        <button
                          type="button"
                          aria-label={
                            expanded
                              ? t('pages.siteTree.collapseSite', { name: site.name })
                              : t('pages.siteTree.expandSite', { name: site.name })
                          }
                          aria-expanded={expanded}
                          onClick={() => toggleSite(site.id)}
                          className={cn(
                            'mt-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded text-fg-subtle transition-colors hover:bg-recessed hover:text-fg',
                            focusRing,
                          )}
                        >
                          <CaretDown
                            weight="bold"
                            className={cn(
                              'h-3.5 w-3.5 transition-transform duration-150',
                              !expanded && '-rotate-90',
                            )}
                          />
                        </button>
                        <button
                          type="button"
                          onClick={() => toggleSite(site.id)}
                          className={cn(
                            'truncate rounded text-left text-sm font-semibold text-fg-strong transition-colors hover:text-link',
                            focusRing,
                          )}
                        >
                          {site.name}
                        </button>
                        {site.is_system && (
                          <Badge tone="info" size="sm">
                            {t('pages.siteTree.systemBadge')}
                          </Badge>
                        )}
                        <Badge tone={statusTone} size="sm" dot>
                          {t(`status.${site.status}`, site.status)}
                        </Badge>
                        <ListenerStateBadge state={site.listener_state} />
                        <div className="flex flex-wrap items-center gap-1.5">
                          {(site.ports ?? []).map((port, index) => {
                            const proto = port.protocol === 'https' ? 'https' : 'http'
                            return (
                              <span
                                key={port.id ?? `${site.id}-port-${index}`}
                                className="inline-flex items-center gap-1 rounded-md border border-line bg-recessed px-1.5 py-0.5"
                              >
                                <span className="pw-mono text-xs text-fg">{portLabel(port)}</span>
                                <Badge tone={proto === 'https' ? 'warning' : 'info'} size="sm">
                                  {proto === 'https'
                                    ? t('pages.siteTree.protocolHttps')
                                    : t('pages.siteTree.protocolHttp')}
                                </Badge>
                              </span>
                            )
                          })}
                        </div>
                        <div className="ml-auto flex shrink-0 items-center gap-1">
                          <Link
                            to={`/sites/${site.id}`}
                            aria-label={t('pages.siteTree.openSiteAria', { name: site.name })}
                            className={cn(
                              'inline-flex h-8 items-center gap-1 rounded-md px-2 text-xs font-medium text-link transition-colors hover:bg-recessed',
                              focusRing,
                            )}
                          >
                            {t('pages.siteTree.openSite')}
                            <ArrowSquareOut weight="bold" className="h-3.5 w-3.5" />
                          </Link>
                          <Button
                            size="icon"
                            variant="ghost"
                            aria-label={t('pages.siteTree.editSiteAria', { name: site.name })}
                            onClick={() => setEditSite(site)}
                            icon={<PencilSimple weight="duotone" className="h-4 w-4" />}
                          />
                        </div>
                      </div>

                      {expanded && (
                        <div className="ml-5 border-l border-line pb-2 pl-3">
                          {vsites.length === 0 ? (
                            <p className="py-2 pl-3 text-xs text-fg-subtle">
                              {t('pages.siteTree.noVirtualSites')}
                            </p>
                          ) : (
                            <ul>
                              {vsites.map((vsite) => {
                                const summary = hostSummary(
                                  vsite.hosts,
                                  t('pages.siteTree.noHosts'),
                                )
                                const poolName = vsite.default_pool_id
                                  ? entries?.get(vsite.default_pool_id)
                                  : undefined
                                const poolLabel = poolName
                                  ? poolName
                                  : vsite.default_pool_id
                                    ? `${vsite.default_pool_id.slice(0, 8)}…`
                                    : t('pages.siteTree.noPoolValue')
                                return (
                                  <li
                                    key={vsite.id}
                                    className="relative flex flex-wrap items-center gap-x-2 gap-y-1 py-2 pl-3 pr-2 before:absolute before:left-0 before:top-1/2 before:h-px before:w-2.5 before:bg-line"
                                  >
                                    <span className="truncate text-sm font-medium text-fg">
                                      {vsite.name}
                                    </span>
                                    {vsite.is_default && (
                                      <Badge tone="brand" size="sm">
                                        {t('pages.siteTree.defaultBadge')}
                                      </Badge>
                                    )}
                                    {!vsite.enabled && (
                                      <Badge tone="neutral" size="sm">
                                        {t('pages.siteTree.disabledBadge')}
                                      </Badge>
                                    )}
                                    <Badge tone="neutral" size="sm">
                                      {t('pages.siteTree.priority')} {vsite.priority}
                                    </Badge>
                                    <span
                                      className="inline-block max-w-[260px] truncate text-xs text-fg-subtle"
                                      title={summary}
                                    >
                                      {summary}
                                    </span>
                                    <span className="text-xs text-fg-subtle">
                                      {t('pages.siteTree.defaultPool')}:{' '}
                                      <span className="text-fg">{poolLabel}</span>
                                    </span>
                                    <div className="ml-auto flex shrink-0 items-center gap-1">
                                      <Button
                                        size="icon"
                                        variant="ghost"
                                        aria-label={t('pages.siteTree.editVirtualSiteAria', {
                                          name: vsite.name,
                                        })}
                                        onClick={() =>
                                          setEditVsite({ siteId: site.id, vsiteId: vsite.id })
                                        }
                                        icon={
                                          <PencilSimple weight="duotone" className="h-4 w-4" />
                                        }
                                      />
                                    </div>
                                  </li>
                                )
                              })}
                            </ul>
                          )}
                        </div>
                      )}
                    </div>
                  </li>
                )
              })}
            </ul>
          )}
        </CardBody>
      </Card>

      {editSite && (
        <SiteSettingsDialog
          open
          siteId={editSite.id}
          onClose={() => setEditSite(null)}
          onSaved={refreshTree}
        />
      )}
      {editVsite && (
        <VirtualSiteSettingsDialog
          open
          siteId={editVsite.siteId}
          vsiteId={editVsite.vsiteId}
          onClose={() => setEditVsite(null)}
          onSaved={refreshTree}
        />
      )}
    </div>
  )
}

export default SiteTreePage
