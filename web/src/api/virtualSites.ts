import { apiClient } from './client'
import type {
  CreateVirtualSiteRequest,
  CreateVirtualSiteRouteRequest,
  RouteSimulateRequest,
  RouteSimulateResponse,
  UpdateVirtualSiteRequest,
  UpdateVirtualSiteRouteRequest,
  VirtualSite,
  VirtualSiteListResponse,
  VirtualSiteRoute,
  VirtualSiteSsl,
} from './types'

/**
 * Virtual sites, their routes, certificates and the match simulator —
 * `/api/v1/sites/{site_id}/virtual-sites` (contract §4.2).
 *
 * A virtual site belongs to one port site. Route tables are scoped per
 * virtual site; the site-level upstream pools are shared.
 */
export const virtualSitesApi = {
  list: (siteId: string) =>
    apiClient.get<VirtualSiteListResponse>(`/sites/${siteId}/virtual-sites`),

  get: (siteId: string, vsId: string) =>
    apiClient.get<VirtualSite>(`/sites/${siteId}/virtual-sites/${vsId}`),

  create: (siteId: string, data: CreateVirtualSiteRequest) =>
    apiClient.post<VirtualSite>(`/sites/${siteId}/virtual-sites`, data),

  update: (siteId: string, vsId: string, data: UpdateVirtualSiteRequest) =>
    apiClient.put<VirtualSite>(`/sites/${siteId}/virtual-sites/${vsId}`, data),

  delete: (siteId: string, vsId: string) =>
    apiClient.delete<void>(`/sites/${siteId}/virtual-sites/${vsId}`),

  clone: (siteId: string, vsId: string, name: string) =>
    apiClient.post<VirtualSite>(`/sites/${siteId}/virtual-sites/${vsId}/clone`, { name }),

  reorder: (siteId: string, order: string[]) =>
    apiClient.put<void>(`/sites/${siteId}/virtual-sites/reorder`, { order }),

  /* ── Routes ─────────────────────────────────────────────────────── */
  listRoutes: (siteId: string, vsId: string) =>
    apiClient.get<VirtualSiteRoute[]>(
      `/sites/${siteId}/virtual-sites/${vsId}/routes`,
    ),

  createRoute: (siteId: string, vsId: string, data: CreateVirtualSiteRouteRequest) =>
    apiClient.post<VirtualSiteRoute>(
      `/sites/${siteId}/virtual-sites/${vsId}/routes`,
      data,
    ),

  updateRoute: (
    siteId: string,
    vsId: string,
    routeId: string,
    data: UpdateVirtualSiteRouteRequest,
  ) =>
    apiClient.put<VirtualSiteRoute>(
      `/sites/${siteId}/virtual-sites/${vsId}/routes/${routeId}`,
      data,
    ),

  deleteRoute: (siteId: string, vsId: string, routeId: string) =>
    apiClient.delete<void>(
      `/sites/${siteId}/virtual-sites/${vsId}/routes/${routeId}`,
    ),

  /* ── Certificate ────────────────────────────────────────────────── */
  getSsl: (siteId: string, vsId: string) =>
    apiClient.get<VirtualSiteSsl | null>(
      `/sites/${siteId}/virtual-sites/${vsId}/ssl`,
    ),

  upsertSsl: (siteId: string, vsId: string, data: Record<string, unknown>) =>
    apiClient.put<VirtualSiteSsl>(
      `/sites/${siteId}/virtual-sites/${vsId}/ssl`,
      data,
    ),

  deleteSsl: (siteId: string, vsId: string) =>
    apiClient.delete<void>(`/sites/${siteId}/virtual-sites/${vsId}/ssl`),

  /* ── Match simulator ────────────────────────────────────────────── */
  simulate: (siteId: string, data: RouteSimulateRequest) =>
    apiClient.post<RouteSimulateResponse>(`/sites/${siteId}/route-simulate`, data),
}

export const virtualSiteKeys = {
  all: ['virtual-sites'] as const,
  list: (siteId: string) => [...virtualSiteKeys.all, siteId, 'list'] as const,
  detail: (siteId: string, vsId: string) =>
    [...virtualSiteKeys.all, siteId, 'detail', vsId] as const,
  routes: (siteId: string, vsId: string) =>
    [...virtualSiteKeys.all, siteId, 'routes', vsId] as const,
  ssl: (siteId: string, vsId: string) =>
    [...virtualSiteKeys.all, siteId, 'ssl', vsId] as const,
}

export default virtualSitesApi
