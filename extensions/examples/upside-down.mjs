// Turns every web page upside down. Shows how to change a response before the browser sees it.

export function response(res) {
  if (!res.headers.get('Content-Type')?.includes('text/html')) return;
  res.body += '<style>html { transform: rotate(180deg) }</style>';
}
