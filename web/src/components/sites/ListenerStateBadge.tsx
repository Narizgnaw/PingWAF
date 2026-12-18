import { useTranslation } from 'react-i18next'
import { Badge, type BadgeTone } from '@/components/ui/Badge'

const STATE_TONES: Record<string, BadgeTone> = {
  synced: 'success',
  pending: 'warning',
  applying: 'info',
  failed: 'danger',
  unsupported: 'neutral',
}

export function listenerStateTone(state?: string | null): BadgeTone {
  return STATE_TONES[state ?? ''] ?? 'neutral'
}

/**
 * Badge for `sites.listener_state` (contract §4.4):
 * synced / pending / applying / failed / unsupported.
 */
export function ListenerStateBadge({
  state,
  className,
}: {
  state?: string | null
  className?: string
}) {
  const { t } = useTranslation()
  const key = state || 'unknown'
  const label = t(`pages.portSites.listenerState.${key}`, key)
  return (
    <Badge tone={listenerStateTone(state)} dot className={className}>
      {label}
    </Badge>
  )
}
