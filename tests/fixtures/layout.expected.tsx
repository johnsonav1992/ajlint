for (let [position, file] of attached.entries()) {
  await save({
    position,
    file,
  })
}

const map = new Map(rows.map((row) => [row.id, row]))

const a = <span>Notes</span>

const b = (
  <p>
    one two three four
  </p>
)

const recorded = result.ok
  ? await record({
      id,
      today,
    })
  : null

const outcome = a === 'x'
  ? 'x'
  : (a === 'y'
    ? 'y'
    : 'z')

const toast = appealToast(violation, params.get('appealed'))
  ?? cancelToast(violation, params.get('canceled'))
  ?? editToast(violation)

if (sent) {
  send(violation, {
    stage,
    now,
  })
} else stop()

const handlers = {
  invalid: (
    bad,
    {
      violation,
      now,
    },
  ) => ({
    bad,
    violation,
  }),
  commit: (
    good,
    {
      violation,
      ...rest
    }: Context,
  ) => good,
}

import { sendClosedEmail, sendDenialEmail, sendHearingCanceledEmail, sendHearingEmail, sendLienEmail } from './mail'

export type Result = {
  ok: true
  values: CommitteeValues
  errors: CommitteeErrors
  warnings: CommitteeWarnings
  extra: string
}

function guard() {
  if (
    request.outcome !== 'approved'
    && request.outcome !== 'denied'
    && request.outcome !== 'changes_requested'
  ) return notFound(context)
}

const text = (html: string) =>
  html.replace(/<style[\s\S]*?<\/style>/g, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ')

const drawer = context.url.searchParams.has('appeal')
  ? appealDrawerOf(violation, now, isBoardMember(context.auth.identity))
  : null

let owing = request.reviewers.find(
  (reviewer) => reviewer.personId === formText(context.formData, 'memberId') && reviewer.vote === null,
)

export const sendAbatement = (violation: ViolationCase, body: string, origin: URL, now: Date, extra: boolean) =>
  deliver(body)

save(database, upload, {
  uploadedBy: context.auth.identity.personId,
  folderId: folder.id,
  visibility: 'committee',
})

function check() {
  if (
    !mayManageDecision(context.auth.identity, request.reviewers.map((reviewer) => reviewer.personId))
  ) return forbidden('You can’t send this.')
}

const label = ready
  ? {
      id: person.id,
      label: match.label,
    }
  : null

const view = open
  ? (
      <Drawer
        id={id}
        onClose={close}
      />
    )
  : null

const isCurrent = (row: { startedOn: string; endedOn: string | null }, today: ISODate) =>
  row.startedOn <= today && (row.endedOn === null || row.endedOn > today)

const data = form([
  ['titleId', 't1'],
  ['startsOn', '2026-12-01'],
])

let next = again
  ? `${base}?${new URLSearchParams({
      email: again.email,
      again: '1',
    })}`
  : other

let hung = again
  ? `${base}?${new URLSearchParams({
      email: again.email,
      again: '1',
    })}`
  : other

function show() {
  return context.render(
    <ForgotPage
      email={result.email}
      error={result.error}
    />,
    { status: 422 },
  )
}
