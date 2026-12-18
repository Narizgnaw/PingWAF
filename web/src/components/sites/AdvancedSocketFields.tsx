import { useTranslation } from 'react-i18next'
import { ArrowClockwise } from '@phosphor-icons/react'
import { Input } from '@/components/ui/Input'
import { Switch } from '@/components/ui/Switch'
import { Button } from '@/components/ui/Button'
import type { SocketOpts, SoKeepaliveOpts } from '@/api/types'

const DEFAULT_FASTOPEN = 4096
const DEFAULT_BUF = 212992
const DEFAULT_KEEPALIVE: Required<SoKeepaliveOpts> = {
  idle_secs: 7200,
  interval_secs: 75,
  count: 9,
}

/**
 * Per-port advanced socket options (site tree revision).
 *
 * Only the options the engine actually honours are shown: SO_REUSEPORT,
 * IPv6-only (only when the bind address is IPv6), TCP Fast Open (switch + queue
 * length), TCP Keepalive (switch + idle/interval/count), rcvbuf and sndbuf.
 * Fields that are not edited here are preserved verbatim from `value` so
 * saving never drops stored socket_opts.
 */
export function AdvancedSocketFields({
  value,
  bindAddr,
  onChange,
  disabled = false,
}: {
  value: SocketOpts | null | undefined
  bindAddr: string
  onChange: (next: SocketOpts) => void
  disabled?: boolean
}) {
  const { t } = useTranslation()
  const raw = value ?? {}
  const ipv6 = bindAddr.includes(':')
  const fastopen = raw.fastopen ?? 0
  const fastopenOn = fastopen > 0
  const rcvbuf = raw.rcvbuf ?? 0
  const sndbuf = raw.sndbuf ?? 0
  const ka = raw.so_keepalive ?? {}
  const keepaliveOn = Boolean(ka.idle_secs || ka.interval_secs || ka.count)

  const patch = (next: Partial<SocketOpts>) => onChange({ ...raw, ...next })
  const setKeepalive = (next: Partial<SoKeepaliveOpts>) =>
    patch({
      so_keepalive: {
        idle_secs: ka.idle_secs ?? 0,
        interval_secs: ka.interval_secs ?? 0,
        count: ka.count ?? 0,
        ...next,
      },
    })

  const toNonNegInt = (input: string): number => {
    if (input.trim() === '') return 0
    const parsed = Number(input)
    return Number.isFinite(parsed) && parsed >= 0 ? Math.floor(parsed) : 0
  }

  const resetDefaults = () => {
    onChange({
      ...raw,
      reuseport: false,
      ipv6only: false,
      fastopen: 0,
      rcvbuf: 0,
      sndbuf: 0,
      so_keepalive: { idle_secs: 0, interval_secs: 0, count: 0 },
    })
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="grid gap-4 sm:grid-cols-2">
        <Switch
          checked={Boolean(raw.reuseport)}
          disabled={disabled}
          onCheckedChange={(reuseport) => patch({ reuseport })}
          label={t('pages.siteTree.socket.reuseport')}
          description={t('pages.siteTree.socket.reuseportHint')}
        />
        {ipv6 && (
          <Switch
            checked={Boolean(raw.ipv6only)}
            disabled={disabled}
            onCheckedChange={(ipv6only) => patch({ ipv6only })}
            label={t('pages.siteTree.socket.ipv6only')}
            description={t('pages.siteTree.socket.ipv6onlyHint')}
          />
        )}
      </div>

      <div className="flex flex-col gap-3 rounded-md border border-line bg-recessed/30 p-3">
        <Switch
          checked={fastopenOn}
          disabled={disabled}
          onCheckedChange={(checked) =>
            patch({ fastopen: checked ? (fastopen > 0 ? fastopen : DEFAULT_FASTOPEN) : 0 })
          }
          label={t('pages.siteTree.socket.fastopen')}
          description={t('pages.siteTree.socket.fastopenHint')}
        />
        {fastopenOn && (
          <Input
            type="number"
            min={1}
            label={t('pages.siteTree.socket.fastopenQueue')}
            hint={t('pages.siteTree.socket.fastopenQueueHint')}
            value={fastopen > 0 ? String(fastopen) : ''}
            placeholder={String(DEFAULT_FASTOPEN)}
            disabled={disabled}
            className="max-w-[200px]"
            onChange={(e) => patch({ fastopen: toNonNegInt(e.target.value) })}
          />
        )}
      </div>

      <div className="flex flex-col gap-3 rounded-md border border-line bg-recessed/30 p-3">
        <Switch
          checked={keepaliveOn}
          disabled={disabled}
          onCheckedChange={(checked) =>
            patch({
              so_keepalive: checked
                ? keepaliveOn
                  ? ka
                  : { ...DEFAULT_KEEPALIVE }
                : { idle_secs: 0, interval_secs: 0, count: 0 },
            })
          }
          label={t('pages.siteTree.socket.keepalive')}
          description={t('pages.siteTree.socket.keepaliveHint')}
        />
        {keepaliveOn && (
          <>
            <div className="grid gap-3 sm:grid-cols-3">
              <Input
                type="number"
                min={0}
                label={t('pages.siteTree.socket.keepaliveIdle')}
                value={(ka.idle_secs ?? 0) > 0 ? String(ka.idle_secs) : ''}
                placeholder={String(DEFAULT_KEEPALIVE.idle_secs)}
                disabled={disabled}
                onChange={(e) => setKeepalive({ idle_secs: toNonNegInt(e.target.value) })}
              />
              <Input
                type="number"
                min={0}
                label={t('pages.siteTree.socket.keepaliveInterval')}
                value={(ka.interval_secs ?? 0) > 0 ? String(ka.interval_secs) : ''}
                placeholder={String(DEFAULT_KEEPALIVE.interval_secs)}
                disabled={disabled}
                onChange={(e) => setKeepalive({ interval_secs: toNonNegInt(e.target.value) })}
              />
              <Input
                type="number"
                min={0}
                label={t('pages.siteTree.socket.keepaliveCount')}
                value={(ka.count ?? 0) > 0 ? String(ka.count) : ''}
                placeholder={String(DEFAULT_KEEPALIVE.count)}
                disabled={disabled}
                onChange={(e) => setKeepalive({ count: toNonNegInt(e.target.value) })}
              />
            </div>
            <p className="text-xs text-fg-subtle">
              {t('pages.siteTree.socket.keepaliveDefaults')}
            </p>
          </>
        )}
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <Input
          type="number"
          min={0}
          label={t('pages.siteTree.socket.rcvbuf')}
          hint={t('pages.siteTree.socket.bufDefaultHint')}
          value={rcvbuf > 0 ? String(rcvbuf) : ''}
          placeholder={String(DEFAULT_BUF)}
          disabled={disabled}
          onChange={(e) => patch({ rcvbuf: toNonNegInt(e.target.value) })}
        />
        <Input
          type="number"
          min={0}
          label={t('pages.siteTree.socket.sndbuf')}
          hint={t('pages.siteTree.socket.bufDefaultHint')}
          value={sndbuf > 0 ? String(sndbuf) : ''}
          placeholder={String(DEFAULT_BUF)}
          disabled={disabled}
          onChange={(e) => patch({ sndbuf: toNonNegInt(e.target.value) })}
        />
      </div>

      {!disabled && (
        <div className="flex justify-end">
          <Button
            size="sm"
            variant="secondary"
            icon={<ArrowClockwise weight="duotone" className="h-3.5 w-3.5" />}
            onClick={resetDefaults}
          >
            {t('pages.siteTree.socket.resetDefaults')}
          </Button>
        </div>
      )}
    </div>
  )
}

export default AdvancedSocketFields
