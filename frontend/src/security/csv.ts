/**
 * One CSV cell. Text that a spreadsheet would run as a formula (it starts with `=`, `+`, `-`, `@`, a tab or a line
 * break) gets a leading `'`, which spreadsheets show as plain text: audit events hold names typed by anyone.
 */
export function csvCell(v: string) {
  const safe = /^\s*[=+\-@\t\r\n]/.test(v) ? `'${v}` : v
  return `"${safe.replace(/"/g, '""')}"`
}
