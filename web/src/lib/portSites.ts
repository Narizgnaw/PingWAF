import type {
  HostPattern,
  Site,
  SiteCustomResponse,
  SiteStaticSite,
  SocketOpts,
  VirtualSite,
} from '@/api/types'

/* ── Listener helpers ─────────────────────────────────────────────── */

/** `0.0.0.0:8080`, `[::]:8080`; falls back to the legacy domain for old rows. */
export function listenerLabel(site: Pick<Site, 'listen_addr' | 'listen_port' | 'domain'>): string {
  if (site.listen_port !== undefined && site.listen_port !== null) {
    const addr = site.listen_addr || '0.0.0.0'
    const host = addr.includes(':') && !addr.startsWith('[') ? `[${addr}]` : addr
    return `${host}:${site.listen_port}`
  }
  return site.domain || '—'
}

/** Protocol is stored as `http` / `https`; missing defaults to `http`. */
export function siteProtocol(site: Pick<Site, 'protocol'>): 'http' | 'https' {
  return site.protocol === 'https' ? 'https' : 'http'
}

/** True when the site has an explicit listener (port site) rather than the legacy domain shape. */
export function isPortSite(site: Pick<Site, 'listen_port'>): boolean {
  return site.listen_port !== undefined && site.listen_port !== null
}

export function isValidBindAddr(value: string): boolean {
  const v = value.trim()
  if (!v) return false
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(v)) {
    return v.split('.').every((oct) => Number(oct) >= 0 && Number(oct) <= 255)
  }
  if (v.includes(':')) {
    try {
      new URL(`http://[${v}]/`)
      return true
    } catch {
      return false
    }
  }
  return false
}

export function isValidPort(value: string): boolean {
  if (!/^\d+$/.test(value.trim())) return false
  const port = Number(value.trim())
  return Number.isInteger(port) && port >= 1 && port <= 65535
}

/* ── Host pattern editing & paste detection ───────────────────────── */

/**
 * Classifies one pasted/typed host line:
 *  - `any` / `*` → any
 *  - `~regex` or regex-looking input → regex (case preserved)
 *  - `*.example.com` (optionally with scheme) → wildcard
 *  - otherwise → exact (scheme, path and port stripped, lower-cased)
 */
export function detectHostPattern(raw: string): HostPattern | null {
  const line = raw.trim()
  if (!line || line.startsWith('#')) return null
  const lower = line.toLowerCase()
  if (lower === 'any' || line === '*') return { type: 'any', value: '' }
  if (line.startsWith('~')) return { type: 'regex', value: line.slice(1).trim() }

  const stripped = lower
    .replace(/^https?:\/\//, '')
    .replace(/\/.*$/, '')
    .replace(/\/+$/, '')
  if (stripped === 'any' || stripped === '*') return { type: 'any', value: '' }
  if (stripped.startsWith('*.')) return { type: 'wildcard', value: stripped }

  // Regex-flavoured input that did not carry the explicit `~` prefix.
  if (/^[\^(]|\\[dwsDWSbB]|\[\d|\(\?|\.\*|\.\+|\\\./.test(line)) {
    return { type: 'regex', value: line }
  }
  const host = stripped.replace(/:\d+$/, '').replace(/\.$/, '')
  if (!host) return null
  return { type: 'exact', value: host }
}

/** Splits multi-line / comma-separated pasted text into host patterns. */
export function parseHostPatterns(text: string): HostPattern[] {
  const out: HostPattern[] = []
  for (const chunk of text.split(/[\r\n,]+/)) {
    const pattern = detectHostPattern(chunk)
    if (pattern) out.push(pattern)
  }
  return out
}

/** Display form used in chips and inputs (round-trips through parseHostPatterns). */
export function formatHostPattern(pattern: HostPattern): string {
  const type = pattern.type || 'exact'
  const value = pattern.value ?? ''
  if (type === 'any') return 'any'
  if (type === 'regex') return value.startsWith('~') ? value : `~${value}`
  if (type === 'wildcard') return value.startsWith('*.') ? value : `*.${value}`
  return value
}

/** Human-readable match summaries used as chips in the virtual-site list. */
export function matchChips(vsite: VirtualSite): { key: string; text: string; kind: string }[] {
  const chips: { key: string; text: string; kind: string }[] = []
  if (vsite.is_default) {
    chips.push({ key: 'default', text: 'default / any', kind: 'default' })
  }
  ;(vsite.hosts ?? []).forEach((h, i) => {
    chips.push({
      key: `host-${i}`,
      text: `Host: ${formatHostPattern(h)}`,
      kind: 'host',
    })
  })
  const condChips = (
    list: { name?: string; op?: string; value?: string | null; case_sensitive?: boolean }[] | undefined,
    prefix: string,
    kind: string,
  ) => {
    ;(list ?? []).forEach((c, i) => {
      const name = c.name || ''
      const op = c.op || 'equals'
      const val = op === 'equals' ? `=${c.value ?? ''}` : ''
      const cs = c.case_sensitive ? ' (Aa)' : ''
      chips.push({ key: `${kind}-${i}`, text: `${prefix}: ${name} ${op}${val}${cs}`, kind })
    })
  }
  condChips(vsite.match_headers, 'Header', 'header')
  condChips(vsite.match_query, 'Query', 'query')
  condChips(vsite.match_cookies, 'Cookie', 'cookie')
  if ((vsite.match_methods ?? []).length > 0) {
    chips.push({
      key: 'methods',
      text: `Method: ${(vsite.match_methods ?? []).join(',')}`,
      kind: 'method',
    })
  }
  if ((vsite.match_ip_ranges ?? []).length > 0) {
    chips.push({
      key: 'ip',
      text: `IP: ${(vsite.match_ip_ranges ?? []).join(',')}`,
      kind: 'ip',
    })
  }
  if (chips.length === 0) {
    chips.push({ key: 'any', text: 'any', kind: 'any' })
  }
  return chips
}

function singleLabelMatch(wildcard: string, exact: string): boolean {
  // `*.example.com` matches exactly one extra label.
  if (!wildcard.startsWith('*.')) return false
  const suffix = wildcard.slice(1) // ".example.com"
  if (!exact.endsWith(suffix)) return false
  const label = exact.slice(0, exact.length - suffix.length)
  return label.length > 0 && !label.includes('.')
}

/**
 * Detects virtual sites whose Host conditions overlap (duplicate exact hosts or
 * an exact host covered by another virtual site's wildcard). The result maps
 * the virtual-site id to the conflicting host values for a warning tooltip.
 */
export function hostConflicts(vsites: VirtualSite[]): Map<string, string[]> {
  const conflicts = new Map<string, string[]>()
  const list = vsites.filter((v) => !v.is_default)
  const add = (id: string, value: string) => {
    const current = conflicts.get(id) ?? []
    if (!current.includes(value)) current.push(value)
    conflicts.set(id, current)
  }
  for (let i = 0; i < list.length; i++) {
    for (let j = i + 1; j < list.length; j++) {
      const a = list[i]
      const b = list[j]
      for (const ha of a.hosts ?? []) {
        for (const hb of b.hosts ?? []) {
          if (!ha.value || !hb.value) continue
          const va = ha.value.toLowerCase()
          const vb = hb.value.toLowerCase()
          const exactA = (ha.type || 'exact') === 'exact'
          const exactB = (hb.type || 'exact') === 'exact'
          const wildA = ha.type === 'wildcard'
          const wildB = hb.type === 'wildcard'
          if (exactA && exactB && va === vb) {
            add(a.id, ha.value)
            add(b.id, hb.value)
          } else if (exactA && wildB && singleLabelMatch(vb, va)) {
            add(a.id, ha.value)
            add(b.id, hb.value)
          } else if (exactB && wildA && singleLabelMatch(va, vb)) {
            add(a.id, ha.value)
            add(b.id, hb.value)
          }
        }
      }
    }
  }
  return conflicts
}

/* ── Socket options ───────────────────────────────────────────────── */

export type SocketOptionStatus = 'effective' | 'pending' | 'unsupported'

/** Contract §1.7: options the engine does not apply yet must be shown disabled. */
const SOCKET_OPTION_STATUS: Record<string, { status: SocketOptionStatus; hintKey: string }> = {
  backlog: { status: 'pending', hintKey: 'pages.portSites.socket.backlogPending' },
  deferred: { status: 'pending', hintKey: 'pages.portSites.socket.deferredPending' },
  accept_filter: { status: 'unsupported', hintKey: 'pages.portSites.socket.acceptFilterUnsupported' },
  proxy_protocol: { status: 'unsupported', hintKey: 'pages.portSites.socket.proxyProtocolUnsupported' },
}

export function socketOptionStatus(key: string): SocketOptionStatus {
  return SOCKET_OPTION_STATUS[key]?.status ?? 'effective'
}

export function socketOptionHintKey(key: string): string | null {
  return SOCKET_OPTION_STATUS[key]?.hintKey ?? null
}

export const EMPTY_SOCKET_OPTS: Required<SocketOpts> = {
  backlog: 0,
  rcvbuf: 0,
  sndbuf: 0,
  so_keepalive: { idle_secs: 0, interval_secs: 0, count: 0 },
  deferred: false,
  accept_filter: '',
  reuseport: false,
  fastopen: 0,
  ipv6only: false,
  proxy_protocol: false,
}

/** Fills missing fields so partial/legacy payloads never crash the form. */
export function normalizeSocketOpts(raw: SocketOpts | null | undefined): Required<SocketOpts> {
  const opts = raw ?? {}
  return {
    ...EMPTY_SOCKET_OPTS,
    ...opts,
    so_keepalive: { ...EMPTY_SOCKET_OPTS.so_keepalive, ...(opts.so_keepalive ?? {}) },
    accept_filter: opts.accept_filter ?? '',
  }
}

/** Drops zero/empty optional socket fields so the server's range checks pass. */
export function compactSocketOpts(opts: SocketOpts): SocketOpts {
  const out: SocketOpts = {}
  const s = normalizeSocketOpts(opts)
  if (s.backlog) out.backlog = s.backlog
  if (s.rcvbuf) out.rcvbuf = s.rcvbuf
  if (s.sndbuf) out.sndbuf = s.sndbuf
  if (s.fastopen) out.fastopen = s.fastopen
  if (s.reuseport) out.reuseport = true
  if (s.ipv6only) out.ipv6only = true
  if (s.deferred) out.deferred = true
  if (s.accept_filter) out.accept_filter = s.accept_filter
  if (s.proxy_protocol) out.proxy_protocol = true
  const ka = s.so_keepalive
  if (ka.idle_secs || ka.interval_secs || ka.count) {
    out.so_keepalive = { ...ka }
  }
  return out
}

/* ── Unmatched response / static page ─────────────────────────────── */

export function normalizeCustomResponse(raw: SiteCustomResponse | null | undefined): Required<SiteCustomResponse> {
  return {
    status_code: raw?.status_code ?? 404,
    content_type: raw?.content_type ?? 'text/html; charset=utf-8',
    body: raw?.body ?? '',
    headers: raw?.headers ?? [],
  }
}

export function normalizeStaticSite(raw: SiteStaticSite | null | undefined): Required<SiteStaticSite> {
  return {
    enabled: raw?.enabled ?? false,
    index_html: raw?.index_html ?? '',
    status_code: raw?.status_code ?? 200,
  }
}

/* ── Simulator input parsing ──────────────────────────────────────── */

/** Parses `name: value` / `name=value` lines into an object (later wins). */
export function parseKeyValueLines(text: string): Record<string, string> {
  const out: Record<string, string> = {}
  for (const chunk of text.split(/\r?\n/)) {
    const line = chunk.trim()
    if (!line || line.startsWith('#')) continue
    const idx = line.search(/[:=]/)
    if (idx <= 0) continue
    const name = line.slice(0, idx).trim()
    const value = line.slice(idx + 1).trim()
    if (name) out[name] = value
  }
  return out
}

export const HTTP_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'] as const
