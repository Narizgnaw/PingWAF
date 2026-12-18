import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMutation } from '@tanstack/react-query'
import { Dialog } from '@/components/ui/Dialog'
import { Button } from '@/components/ui/Button'
import { Input } from '@/components/ui/Input'
import { Select } from '@/components/ui/Select'
import { Switch } from '@/components/ui/Switch'
import { Textarea } from '@/components/ui/Textarea'
import { useToast } from '@/components/ui/Toast'
import { sitesApi } from '@/api/sites'
import { ApiError } from '@/api/client'
import { localizedErrorMessage } from '@/lib/errorMessages'
import {
  draftsToPortInputs,
  hasSitePortDraftErrors,
  listenerLabel,
  newSitePortDraft,
  normalizeCustomResponse,
  normalizeStaticSite,
} from '@/lib/portSites'
import type {
  CreateSiteRequest,
  IpAclDefault,
  Site,
  SiteCustomResponse,
  SiteStaticSite,
  UnmatchedAction,
} from '@/api/types'
import { SitePortsEditor } from './SitePortsEditor'
import type { SitePortDraft } from '@/lib/portSites'

interface CreateFormErrors {
  name?: string
  customStatus?: string
  top?: string
}

function conflictSiteName(err: unknown): string | null {
  if (!(err instanceof ApiError)) return null
  const details = err.details
  if (details && typeof details === 'object') {
    const name = (details as Record<string, unknown>).conflict_site_name
    if (typeof name === 'string' && name.trim()) return name
  }
  return null
}

function initialPorts(): SitePortDraft[] {
  return [newSitePortDraft({ listen_addr: '0.0.0.0', listen_port: '8080', protocol: 'http' })]
}

/**
 * Merged 「新建站点」 dialog: site name + multi-port listener editor (defaults
 * to one `0.0.0.0:8080/http` row) + unmatched action/custom response (collapsible)
 * + optional site-level static page and IP ACL default. Creates the site with a
 * full `ports` array; the caller then opens the apply confirmation flow.
 */
export function SiteCreateDialog(props: {
  open: boolean
  onClose: () => void
  onCreated: (site: Site) => void
}) {
  // Mount the form only while open so every new-site dialog starts fresh
  // without synchronously resetting state inside an effect.
  if (!props.open) return null
  return <SiteCreateDialogForm {...props} />
}

function SiteCreateDialogForm({
  onClose,
  onCreated,
}: {
  open: boolean
  onClose: () => void
  onCreated: (site: Site) => void
}) {
  const { t } = useTranslation()
  const toast = useToast()

  const [name, setName] = useState('')
  const [ports, setPorts] = useState<SitePortDraft[]>(initialPorts)
  const [unmatchedAction, setUnmatchedAction] = useState<UnmatchedAction>('not_found')
  const [customResponse, setCustomResponse] = useState<Required<SiteCustomResponse>>(() =>
    normalizeCustomResponse({}),
  )
  const [customOpen, setCustomOpen] = useState(false)
  const [staticSite, setStaticSite] = useState<Required<SiteStaticSite>>(() =>
    normalizeStaticSite({}),
  )
  const [ipAclDefault, setIpAclDefault] = useState<IpAclDefault>('allow')
  const [showErrors, setShowErrors] = useState(false)
  const [errors, setErrors] = useState<CreateFormErrors>({})

  const create = useMutation({
    mutationFn: (data: CreateSiteRequest) => sitesApi.create(data),
    onSuccess: (site) => {
      toast.success(t('pages.portSites.created'), listenerLabel(site))
      onClose()
      onCreated(site)
    },
    onError: (err) => {
      const code = err instanceof ApiError ? err.code : ''
      if (code === 'site.listener_conflict' || code === 'conflict') {
        const conflictName = conflictSiteName(err)
        setErrors((e) => ({
          ...e,
          top: conflictName
            ? t('errors.listenerConflictNamed', { name: conflictName })
            : localizedErrorMessage(err, t('errors.listenerConflict')),
        }))
        return
      }
      setErrors((e) => ({ ...e, top: localizedErrorMessage(err) }))
    },
    meta: { silentToast: true },
  })

  const close = () => {
    if (create.isPending) return
    onClose()
  }

  const submit = () => {
    setShowErrors(true)
    const next: CreateFormErrors = {}
    const trimmedName = name.trim()
    if (!trimmedName) next.name = t('pages.sites.nameRequired')

    const statusCode = Number(customResponse.status_code)
    if (
      unmatchedAction === 'custom_response' &&
      (!Number.isInteger(statusCode) || statusCode < 100 || statusCode > 599)
    ) {
      next.customStatus = t('pages.siteSettings.statusCodeInvalid')
    }
    if (hasSitePortDraftErrors(ports)) {
      next.top = t('pages.portSites.fixPortErrors')
    }
    setErrors(next)
    if (Object.values(next).some(Boolean)) return

    const portInputs = draftsToPortInputs(ports)
    const first = portInputs[0]
    const payload: CreateSiteRequest = {
      name: trimmedName,
      target_tags: [],
      status: 'active',
      ports: portInputs,
      // Legacy top-level mirror of the first port for old clients.
      listen_addr: first.listen_addr,
      listen_port: first.listen_port,
      protocol: first.protocol,
      socket_opts: first.socket_opts ?? {},
      unmatched_action: unmatchedAction,
      custom_response:
        unmatchedAction === 'custom_response'
          ? {
              status_code: statusCode,
              content_type: customResponse.content_type,
              body: customResponse.body,
              headers: [],
            }
          : {},
      static_site: staticSite.enabled
        ? {
            enabled: true,
            index_html: staticSite.index_html,
            status_code: Number(staticSite.status_code) || 200,
          }
        : {},
      ip_acl_default: ipAclDefault,
    }
    create.mutate(payload)
  }

  return (
    <Dialog
      open
      onClose={create.isPending ? () => undefined : close}
      title={t('pages.sites.newSite')}
      description={t('pages.portSites.createDescription')}
      size="lg"
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={create.isPending}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" onClick={submit} loading={create.isPending}>
            {t('common.create')}
          </Button>
        </>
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
        <Input
          label={t('common.name')}
          value={name}
          placeholder={t('pages.portSites.namePlaceholder')}
          onChange={(e) => setName(e.target.value)}
          error={errors.name}
          autoFocus
          required
        />

        <div className="flex flex-col gap-2">
          <span className="text-[13px] font-medium text-fg-subtle">
            {t('pages.portSites.listenPorts')}
          </span>
          <SitePortsEditor
            value={ports}
            onChange={setPorts}
            showErrors={showErrors}
          />
        </div>

        <Select
          label={t('pages.portSites.unmatchedAction')}
          value={unmatchedAction}
          hint={t('pages.portSites.unmatchedActionHint')}
          options={[
            { value: 'not_found', label: t('pages.portSites.unmatched.notFound') },
            { value: 'custom_response', label: t('pages.portSites.unmatched.customResponse') },
            { value: 'drop', label: t('pages.portSites.unmatched.drop') },
          ]}
          onChange={(e) => {
            const value = e.target.value
            if (value === 'custom_response') {
              setUnmatchedAction('custom_response')
              setCustomOpen(true)
            } else if (value === 'drop') {
              setUnmatchedAction('drop')
            } else {
              setUnmatchedAction('not_found')
            }
          }}
        />

        {unmatchedAction === 'custom_response' && (
          <details
            open={customOpen}
            onToggle={(e) => setCustomOpen(e.currentTarget.open)}
            className="rounded-md border border-line bg-recessed/40 px-3 py-2"
          >
            <summary className="cursor-pointer select-none text-[13px] font-medium text-fg">
              {t('pages.portSites.customResponseParams')}
            </summary>
            <div className="mt-3 flex flex-col gap-3">
              <div className="grid gap-3 sm:grid-cols-[140px_1fr]">
                <Input
                  label={t('pages.siteSettings.statusCode')}
                  type="number"
                  min={100}
                  max={599}
                  value={String(customResponse.status_code)}
                  error={errors.customStatus}
                  onChange={(e) =>
                    setCustomResponse((c) => ({
                      ...c,
                      status_code: Number(e.target.value) || 404,
                    }))
                  }
                />
                <Input
                  label={t('pages.siteSettings.contentType')}
                  value={customResponse.content_type ?? ''}
                  onChange={(e) =>
                    setCustomResponse((c) => ({ ...c, content_type: e.target.value }))
                  }
                />
              </div>
              <Textarea
                label={t('pages.siteSettings.responseBody')}
                mono
                rows={4}
                value={customResponse.body ?? ''}
                onChange={(e) => setCustomResponse((c) => ({ ...c, body: e.target.value }))}
              />
            </div>
          </details>
        )}

        <details className="rounded-md border border-line bg-recessed/40 px-3 py-2">
          <summary className="cursor-pointer select-none text-[13px] font-medium text-fg">
            {t('pages.portSites.siteLevelOptions')}
          </summary>
          <div className="mt-3 flex flex-col gap-4">
            <Switch
              checked={Boolean(staticSite.enabled)}
              onCheckedChange={(enabled) => setStaticSite((s) => ({ ...s, enabled }))}
              label={t('pages.siteSettings.staticEnabled')}
              description={t('pages.siteSettings.staticEnabledHint')}
            />
            {staticSite.enabled && (
              <>
                <Input
                  containerClassName="max-w-[160px]"
                  label={t('pages.siteSettings.statusCode')}
                  type="number"
                  min={100}
                  max={599}
                  value={String(staticSite.status_code)}
                  onChange={(e) =>
                    setStaticSite((s) => ({
                      ...s,
                      status_code: Number(e.target.value) || 200,
                    }))
                  }
                />
                <Textarea
                  label={t('pages.siteSettings.staticHtml')}
                  mono
                  rows={4}
                  value={staticSite.index_html}
                  placeholder="<!doctype html><html>…</html>"
                  onChange={(e) => setStaticSite((s) => ({ ...s, index_html: e.target.value }))}
                />
              </>
            )}
            <Select
              containerClassName="max-w-sm"
              label={t('pages.siteSettings.ipAclDefault')}
              hint={t('pages.siteSettings.ipAclDefaultHint')}
              value={ipAclDefault}
              options={[
                { value: 'allow', label: t('pages.siteSettings.ipAclDefaultAllow') },
                { value: 'deny', label: t('pages.siteSettings.ipAclDefaultDeny') },
              ]}
              onChange={(e) => setIpAclDefault(e.target.value === 'deny' ? 'deny' : 'allow')}
            />
          </div>
        </details>
      </div>
    </Dialog>
  )
}
