import { describe, expect, it } from 'vitest'
import {
  detectHostPattern,
  draftsFromSite,
  draftsToPortInputs,
  formatHostPattern,
  hostConflicts,
  isPortSite,
  isValidBindAddr,
  isValidPort,
  listenerLabel,
  matchChips,
  newSitePortDraft,
  normalizeSocketOpts,
  parseHostPatterns,
  parseKeyValueLines,
  portChipLabel,
  portLabel,
  sitePorts,
  siteProtocol,
  validateSitePortDrafts,
} from '../portSites'
import type { VirtualSite } from '@/api/types'

describe('listener helpers', () => {
  it('formats IPv4 and IPv6 listeners', () => {
    expect(listenerLabel({ listen_addr: '0.0.0.0', listen_port: 8080, domain: '' })).toBe('0.0.0.0:8080')
    expect(listenerLabel({ listen_addr: '::', listen_port: 443, domain: '' })).toBe('[::]:443')
  })

  it('falls back to the legacy domain when no listener exists', () => {
    expect(listenerLabel({ domain: 'example.com' })).toBe('example.com')
    expect(listenerLabel({ domain: '' })).toBe('—')
  })

  it('supports multi-port sites and legacy single-port fallback', () => {
    const site = {
      domain: '',
      listen_addr: '0.0.0.0',
      listen_port: 8080,
      protocol: 'http',
      ports: [
        { id: 'p1', listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http' },
        { id: 'p2', listen_addr: '::', listen_port: 8443, protocol: 'https' },
      ],
    }
    expect(sitePorts(site)).toHaveLength(2)
    expect(listenerLabel(site)).toBe('0.0.0.0:8080, [::]:8443')
    expect(portLabel(site.ports[1])).toBe('[::]:8443')
    expect(portChipLabel(site.ports[0])).toBe('0.0.0.0:8080 HTTP')
    expect(portChipLabel(site.ports[1])).toBe('[::]:8443 HTTPS')
    expect(siteProtocol(site)).toBe('http')
    expect(isPortSite(site)).toBe(true)

    const legacy = { domain: '', listen_addr: '127.0.0.1', listen_port: 9000, protocol: 'https' }
    expect(sitePorts(legacy)).toHaveLength(1)
    expect(listenerLabel(legacy)).toBe('127.0.0.1:9000')
    expect(siteProtocol(legacy)).toBe('https')
  })

  it('keeps saved port ids in PUT payloads and validates duplicates', () => {
    const drafts = draftsFromSite({
      ports: [
        { id: 'p1', listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http' },
        { id: 'p2', listen_addr: '0.0.0.0', listen_port: 8443, protocol: 'https' },
      ],
    })
    expect(draftsToPortInputs(drafts)).toEqual([
      { id: 'p1', listen_addr: '0.0.0.0', listen_port: 8080, protocol: 'http', socket_opts: {} },
      { id: 'p2', listen_addr: '0.0.0.0', listen_port: 8443, protocol: 'https', socket_opts: {} },
    ])
    const withNew = [...drafts, newSitePortDraft({ listen_port: '9090' })]
    expect(draftsToPortInputs(withNew)[2]).not.toHaveProperty('id')

    const duplicate = [
      newSitePortDraft({ key: 'a', listen_addr: '0.0.0.0', listen_port: '8080' }),
      newSitePortDraft({ key: 'b', listen_addr: '0.0.0.0', listen_port: '8080' }),
    ]
    const errors = validateSitePortDrafts(duplicate)
    expect(errors.a?.listen_port).toBe('pages.portSites.duplicatePort')
    expect(errors.b?.listen_port).toBe('pages.portSites.duplicatePort')

    const invalid = validateSitePortDrafts([
      newSitePortDraft({ key: 'x', listen_addr: 'example.com', listen_port: '70000' }),
    ])
    expect(invalid.x?.listen_addr).toBe('pages.portSites.listenAddrInvalid')
    expect(invalid.x?.listen_port).toBe('pages.portSites.listenPortInvalid')
  })

  it('validates bind addresses and ports', () => {
    expect(isValidBindAddr('0.0.0.0')).toBe(true)
    expect(isValidBindAddr('::')).toBe(true)
    expect(isValidBindAddr('127.0.0.1')).toBe(true)
    expect(isValidBindAddr('example.com')).toBe(false)
    expect(isValidBindAddr('300.1.1.1')).toBe(false)
    expect(isValidPort('80')).toBe(true)
    expect(isValidPort('0')).toBe(false)
    expect(isValidPort('70000')).toBe(false)
    expect(isValidPort('abc')).toBe(false)
  })
})

describe('host pattern paste detection', () => {
  it('classifies exact, wildcard, regex and any lines', () => {
    expect(detectHostPattern('Example.COM:8080')).toEqual({ type: 'exact', value: 'example.com' })
    expect(detectHostPattern('https://api.example.com/x')).toEqual({ type: 'exact', value: 'api.example.com' })
    expect(detectHostPattern('*.example.com')).toEqual({ type: 'wildcard', value: '*.example.com' })
    expect(detectHostPattern('~^api-\\d+\\.example\\.com$')).toEqual({
      type: 'regex',
      value: '^api-\\d+\\.example\\.com$',
    })
    expect(detectHostPattern('^api-[0-9]+\\.example\\.com$')).toEqual({
      type: 'regex',
      value: '^api-[0-9]+\\.example\\.com$',
    })
    expect(detectHostPattern('*')).toEqual({ type: 'any', value: '' })
    expect(detectHostPattern('any')).toEqual({ type: 'any', value: '' })
    expect(detectHostPattern('# comment')).toBeNull()
    expect(detectHostPattern('')).toBeNull()
  })

  it('parses multi-line pasted text and formats back', () => {
    const hosts = parseHostPatterns('a.example.com\n*.b.example.com\n~^c\\d\\.example\\.com$')
    expect(hosts.map(formatHostPattern)).toEqual(['a.example.com', '*.b.example.com', '~^c\\d\\.example\\.com$'])
  })
})

describe('match chips and conflict detection', () => {
  const base = (over: Partial<VirtualSite>): VirtualSite => ({
    id: 'v1',
    name: 'v1',
    enabled: true,
    priority: 100,
    is_default: false,
    ...over,
  })

  it('builds chips for every condition dimension', () => {
    const chips = matchChips(
      base({
        hosts: [{ type: 'wildcard', value: '*.example.com' }],
        match_headers: [{ name: 'x-tenant', op: 'equals', value: 'b' }],
        match_query: [{ name: 'debug', op: 'exists' }],
        match_cookies: [{ name: 'sid', op: 'equals', value: '1', case_sensitive: true }],
        match_methods: ['POST', 'PUT'],
        match_ip_ranges: ['10.0.0.0/8'],
      }),
    ).map((c) => c.text)
    expect(chips).toContain('Host: *.example.com')
    expect(chips).toContain('Header: x-tenant equals=b')
    expect(chips).toContain('Query: debug exists')
    expect(chips).toContain('Cookie: sid equals=1 (Aa)')
    expect(chips).toContain('Method: POST,PUT')
    expect(chips).toContain('IP: 10.0.0.0/8')
  })

  it('flags duplicate exact hosts and wildcard overlap', () => {
    const conflicts = hostConflicts([
      base({ id: 'a', hosts: [{ type: 'exact', value: 'api.example.com' }] }),
      base({ id: 'b', hosts: [{ type: 'wildcard', value: '*.example.com' }] }),
      base({ id: 'c', hosts: [{ type: 'exact', value: 'other.test' }] }),
    ])
    expect(conflicts.get('a')).toEqual(['api.example.com'])
    expect(conflicts.get('b')).toEqual(['*.example.com'])
    expect(conflicts.has('c')).toBe(false)
  })
})

describe('socket options and simulator parsing', () => {
  it('fills missing socket options', () => {
    const opts = normalizeSocketOpts({ reuseport: true, so_keepalive: { idle_secs: 30 } })
    expect(opts.reuseport).toBe(true)
    expect(opts.so_keepalive.idle_secs).toBe(30)
    expect(opts.so_keepalive.count).toBe(0)
  })

  it('parses header and cookie lines', () => {
    expect(parseKeyValueLines('Host: api.example.com\nX-Tenant=b\n# skip\nbad')).toEqual({
      Host: 'api.example.com',
      'X-Tenant': 'b',
    })
  })
})
