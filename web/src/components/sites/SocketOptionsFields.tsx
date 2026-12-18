import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Switch } from '@/components/ui/Switch'
import { normalizeSocketOpts } from '@/lib/portSites'
import type { SocketOpts } from '@/api/types'

const DEFAULT_FASTOPEN = 4096
const DEFAULT_BUFFER = 212992
const DEFAULT_KEEPALIVE = { idle_secs: 7200, interval_secs: 75, count: 9 }

/**
 * Advanced per-port socket options (site_ports.socket_opts).
 *
 * Only the options the engine actually applies are shown: reuseport, ipv6only
 * (only for IPv6 bind addresses), TCP Fast Open (switch + queue length) and
 * TCP keepalive (master switch + three values). Buffers stay empty when zero
 * so the system default is visible instead of a misleading `0`.
 */
export function SocketOptionsFields({
  value,
  onChange,
  disabled = false,
  listenAddr,
}: {
  value: SocketOpts | null | undefined
  onChange: (next: SocketOpts) => void
  disabled?: boolean
  /** Current row bind address; `ipv6only` is only offered for IPv6 (contains `:`). */
  listenAddr?: string
}) {
  const { t } = useTranslation()
  const opts = normalizeSocketOpts(value)

  const set = (patch: Partial<SocketOpts>) => onChange({ ...opts, ...patch })
  const setKeepalive = (patch: Partial<Required<SocketOpts>['so_keepalive']>) =>
    onChange({ ...opts, so_keepalive: { ...opts.so_keepalive, ...patch } })

  const num = (raw: string) => {
    if (raw.trim() === '') return 0
    const n = Number(raw)
    return Number.isFinite(n) && n >= 0 ? Math.floor(n) : 0
  }

  const isIpv6 = (listenAddr ?? '').includes(':')
  const fastopenOn = opts.fastopen > 0
  const keepaliveOn = Boolean(
    opts.so_keepalive.idle_secs || opts.so_keepalive.interval_secs || opts.so_keepalive.count,
  )

  const reset = () => onChange(normalizeSocketOpts({}))

  return (
    <div className="flex flex-col gap-4">
      <div className="flex justify-end">
        <Button size="sm" variant="ghost" disabled={disabled} onClick={reset}>
          {t('pages.portSites.socket.reset')}
        </Button>
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1">
          <Switch
            checked={opts.reuseport}
            disabled={disabled}
            onCheckedChange={(reuseport) => set({ reuseport })}
            label={t('pages.portSites.socket.reuseport')}
            description={t('pages.portSites.socket.reuseportHint')}
          />
        </div>
        {isIpv6 && (
          <div className="flex flex-col gap-1">
            <Switch
              checked={opts.ipv6only}
              disabled={disabled}
              onCheckedChange={(ipv6only) => set({ ipv6only })}
              label={t('pages.portSites.socket.ipv6only')}
              description={t('pages.portSites.socket.ipv6onlyHint')}
            />
          </div>
        )}
        <div className="flex flex-col gap-1">
          <Switch
            checked={fastopenOn}
            disabled={disabled}
            onCheckedChange={(on) =>
              set({ fastopen: on ? (opts.fastopen > 0 ? opts.fastopen : DEFAULT_FASTOPEN) : 0 })
            }
            label={t('pages.portSites.socket.fastopen')}
            description={t('pages.portSites.socket.fastopenToggleHint')}
          />
        </div>
        {fastopenOn && (
          <Input
            type="number"
            min={1}
            max={65535}
            label={t('pages.portSites.socket.fastopenQueue')}
            placeholder={String(DEFAULT_FASTOPEN)}
            hint={t('pages.portSites.socket.fastopenQueueHint')}
            value={opts.fastopen > 0 ? String(opts.fastopen) : ''}
            disabled={disabled}
            onChange={(e) => set({ fastopen: num(e.target.value) })}
          />
        )}
        <Input
          type="number"
          min={0}
          label={t('pages.portSites.socket.rcvbuf')}
          placeholder={String(DEFAULT_BUFFER)}
          hint={t('pages.portSites.socket.defaultBufHint')}
          value={opts.rcvbuf ? String(opts.rcvbuf) : ''}
          disabled={disabled}
          onChange={(e) => set({ rcvbuf: num(e.target.value) })}
        />
        <Input
          type="number"
          min={0}
          label={t('pages.portSites.socket.sndbuf')}
          placeholder={String(DEFAULT_BUFFER)}
          hint={t('pages.portSites.socket.defaultBufHint')}
          value={opts.sndbuf ? String(opts.sndbuf) : ''}
          disabled={disabled}
          onChange={(e) => set({ sndbuf: num(e.target.value) })}
        />
      </div>

      <div className="flex flex-col gap-3">
        <Switch
          checked={keepaliveOn}
          disabled={disabled}
          onCheckedChange={(on) =>
            set({
              so_keepalive: on
                ? { ...DEFAULT_KEEPALIVE }
                : { idle_secs: 0, interval_secs: 0, count: 0 },
            })
          }
          label={t('pages.portSites.socket.keepalive')}
          description={t('pages.portSites.socket.keepaliveHint')}
        />
        {keepaliveOn && (
          <div className="grid gap-3 sm:grid-cols-3">
            <Input
              type="number"
              min={1}
              label={t('pages.portSites.socket.keepaliveIdle')}
              placeholder="7200"
              hint={t('pages.portSites.socket.keepaliveIdleHint')}
              value={opts.so_keepalive.idle_secs ? String(opts.so_keepalive.idle_secs) : ''}
              disabled={disabled}
              onChange={(e) => setKeepalive({ idle_secs: num(e.target.value) })}
            />
            <Input
              type="number"
              min={1}
              label={t('pages.portSites.socket.keepaliveInterval')}
              placeholder="75"
              hint={t('pages.portSites.socket.keepaliveIntervalHint')}
              value={
                opts.so_keepalive.interval_secs ? String(opts.so_keepalive.interval_secs) : ''
              }
              disabled={disabled}
              onChange={(e) => setKeepalive({ interval_secs: num(e.target.value) })}
            />
            <Input
              type="number"
              min={1}
              label={t('pages.portSites.socket.keepaliveCount')}
              placeholder="9"
              hint={t('pages.portSites.socket.keepaliveCountHint')}
              value={opts.so_keepalive.count ? String(opts.so_keepalive.count) : ''}
              disabled={disabled}
              onChange={(e) => setKeepalive({ count: num(e.target.value) })}
            />
          </div>
        )}
      </div>
    </div>
  )
}
