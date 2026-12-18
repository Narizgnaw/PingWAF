import { useTranslation } from 'react-i18next'
import { Input } from '@/components/ui/Input'
import { Switch } from '@/components/ui/Switch'
import { cn } from '@/lib/utils'
import { normalizeSocketOpts, socketOptionHintKey, socketOptionStatus } from '@/lib/portSites'
import type { SocketOpts, SoKeepaliveOpts } from '@/api/types'

/**
 * Advanced listener/socket options (contract §1.7 / §2.1 `sites.socket_opts`).
 *
 * Options the engine cannot apply yet (`backlog`, `deferred`, `accept_filter`,
 * `proxy_protocol`) stay editable in storage terms but are rendered disabled
 * with an explicit hint so the operator never believes they took effect.
 */
export function SocketOptionsFields({
  value,
  onChange,
  disabled = false,
}: {
  value: SocketOpts | null | undefined
  onChange: (next: SocketOpts) => void
  disabled?: boolean
}) {
  const { t } = useTranslation()
  const opts = normalizeSocketOpts(value)

  const set = (patch: Partial<SocketOpts>) => onChange({ ...opts, ...patch })
  const setKeepalive = (patch: Partial<SoKeepaliveOpts>) =>
    onChange({ ...opts, so_keepalive: { ...opts.so_keepalive, ...patch } })

  const num = (raw: string) => {
    const n = Number(raw)
    return Number.isFinite(n) && n >= 0 ? Math.floor(n) : 0
  }

  const statusNote = (key: string) => {
    const status = socketOptionStatus(key)
    const hintKey = socketOptionHintKey(key)
    if (status === 'effective' || !hintKey) return null
    return (
      <p
        className={cn(
          'text-xs leading-relaxed',
          status === 'unsupported' ? 'text-fg-subtle' : 'text-fg-warning',
        )}
      >
        {t(hintKey)}
      </p>
    )
  }

  const blocked = (key: string) => disabled || socketOptionStatus(key) !== 'effective'

  return (
    <div className="flex flex-col gap-4">
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1">
          <Switch
            checked={opts.reuseport}
            disabled={blocked('reuseport')}
            onCheckedChange={(reuseport) => set({ reuseport })}
            label={t('pages.portSites.socket.reuseport')}
            description={t('pages.portSites.socket.reuseportHint')}
          />
        </div>
        <div className="flex flex-col gap-1">
          <Switch
            checked={opts.ipv6only}
            disabled={blocked('ipv6only')}
            onCheckedChange={(ipv6only) => set({ ipv6only })}
            label={t('pages.portSites.socket.ipv6only')}
            description={t('pages.portSites.socket.ipv6onlyHint')}
          />
        </div>
        <Input
          type="number"
          min={0}
          max={65535}
          label={t('pages.portSites.socket.fastopen')}
          hint={t('pages.portSites.socket.fastopenHint')}
          value={String(opts.fastopen)}
          disabled={blocked('fastopen')}
          onChange={(e) => set({ fastopen: num(e.target.value) })}
        />
        <Input
          type="number"
          min={0}
          max={65535}
          label={t('pages.portSites.socket.backlog')}
          value={String(opts.backlog)}
          disabled={blocked('backlog')}
          onChange={(e) => set({ backlog: num(e.target.value) })}
          hint={statusNote('backlog') ?? undefined}
        />
        <Input
          type="number"
          min={0}
          label={t('pages.portSites.socket.rcvbuf')}
          hint={t('pages.portSites.socket.bufHint')}
          value={String(opts.rcvbuf)}
          disabled={blocked('rcvbuf')}
          onChange={(e) => set({ rcvbuf: num(e.target.value) })}
        />
        <Input
          type="number"
          min={0}
          label={t('pages.portSites.socket.sndbuf')}
          hint={t('pages.portSites.socket.bufHint')}
          value={String(opts.sndbuf)}
          disabled={blocked('sndbuf')}
          onChange={(e) => set({ sndbuf: num(e.target.value) })}
        />
      </div>

      <div className="flex flex-col gap-2">
        <p className="text-[13px] font-medium text-fg-subtle">
          {t('pages.portSites.socket.keepalive')}
        </p>
        <div className="grid gap-3 sm:grid-cols-3">
          <Input
            type="number"
            min={0}
            label={t('pages.portSites.socket.keepaliveIdle')}
            value={String(opts.so_keepalive.idle_secs)}
            disabled={disabled}
            onChange={(e) => setKeepalive({ idle_secs: num(e.target.value) })}
          />
          <Input
            type="number"
            min={0}
            label={t('pages.portSites.socket.keepaliveInterval')}
            value={String(opts.so_keepalive.interval_secs)}
            disabled={disabled}
            onChange={(e) => setKeepalive({ interval_secs: num(e.target.value) })}
          />
          <Input
            type="number"
            min={0}
            label={t('pages.portSites.socket.keepaliveCount')}
            value={String(opts.so_keepalive.count)}
            disabled={disabled}
            onChange={(e) => setKeepalive({ count: num(e.target.value) })}
          />
        </div>
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1">
          <Switch
            checked={opts.deferred}
            disabled={blocked('deferred')}
            onCheckedChange={(deferred) => set({ deferred })}
            label={t('pages.portSites.socket.deferred')}
            description={statusNote('deferred') ?? t('pages.portSites.socket.deferredHint')}
          />
        </div>
        <div className="flex flex-col gap-1">
          <Switch
            checked={opts.proxy_protocol}
            disabled={blocked('proxy_protocol')}
            onCheckedChange={(proxy_protocol) => set({ proxy_protocol })}
            label={t('pages.portSites.socket.proxyProtocol')}
            description={statusNote('proxy_protocol') ?? t('pages.portSites.socket.proxyProtocolHint')}
          />
        </div>
        <Input
          label={t('pages.portSites.socket.acceptFilter')}
          value={opts.accept_filter ?? ''}
          disabled={blocked('accept_filter')}
          placeholder="dataready"
          onChange={(e) => set({ accept_filter: e.target.value })}
          hint={statusNote('accept_filter') ?? undefined}
        />
      </div>
    </div>
  )
}
