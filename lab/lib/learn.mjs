// The course pages: /learn and /learn/A01 to /learn/A10.
import { esc, page, progress, redirect } from './http.mjs';
import { EXERCISES } from './exercises.mjs';
import { LESSONS } from './lessons.mjs';

/** The markup of lessons.mjs. Everything is escaped first. */
const text = (s) => esc(s)
  .replace(/`([^`]+)`/g, '<code>$1</code>')
  .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
  .replace(/\[([^\]]+)\]\((\/[^)\s]*)\)/g, '<a href="$2">$1</a>');
const paragraphs = (list) => list.map((s) => `<p>${text(s)}</p>`).join('\n');
const items = (tag, list) => `<${tag}>${list.map((s) => `<li>${text(s)}</li>`).join('\n')}</${tag}>`;

const exercisesOf = (lesson) => EXERCISES.filter((e) => e.owasp === lesson.id);
const done = (list) => list.filter((e) => progress.has(e.id)).length;
const tick = (e) => (progress.has(e.id) ? '&#10003; ' : '');

function index(ctx) {
  page(ctx, 'Learn the OWASP Top 10', `
<p>The OWASP Top 10 lists the most serious kinds of security problems in web applications. This course follows the 2025 edition: ten short lessons, each with flaws to find in this shop.</p>
<p>In every lesson you break something, see why it broke, and learn how to fix it. Solved so far: <strong>${done(EXERCISES)} of ${EXERCISES.length}</strong> exercises. This count is kept until the lab stops.</p>
<h2>Before you start</h2>
${items('ol', [
    'Start Hermaion, open **Settings** and press **Launch browser**. Open this page in that browser.',
    'Click around the shop. The requests appear in **History** in Hermaion.',
    'Know two keys: in History, `r` sends a request to the Repeater, where you change and resend it. `i` sends it to the Intruder, which tries many values.',
  ])}
<p>New to all of this? Take them in this order: A05, A01, A07, A04, A08, A10, A06, A02, A09, A03.</p>
<table><tr><th>Lesson</th><th>Topic</th><th>Solved</th></tr>
${LESSONS.map((l) => {
    const own = exercisesOf(l);
    return `<tr><td>${l.id}</td><td><a href="/learn/${l.id}">${esc(l.name)}</a></td><td>${done(own)} of ${own.length}</td></tr>`;
  }).join('\n')}</table>
<p>Only do this to systems you have permission to test. This lab is one of them.</p>`);
}

function lesson(ctx, m) {
  const at = LESSONS.findIndex((l) => l.id === m[1].toUpperCase());
  const l = LESSONS[at];
  if (!l) return page(ctx, 'Not found', '<p>There is no such lesson. <a href="/learn">All lessons</a></p>', { status: 404 });
  if (m[1] !== l.id) return redirect(ctx, `/learn/${l.id}`);
  const own = exercisesOf(l);
  const guided = own.find((e) => e.id === l.walk.exercise);
  const rest = own.filter((e) => e !== guided);
  const near = (other, label) => (other ? `<a href="/learn/${other.id}">${label}: ${other.id} ${esc(other.name)}</a>` : '');
  page(ctx, `${l.id}: ${l.name}`, `
${paragraphs(l.idea)}
<h2>How to spot it</h2>
${items('ul', l.spot)}
<h2>Try it: ${tick(guided)}${esc(guided.title)}</h2>
${items('ol', l.walk.steps)}
<details><summary>Why it worked</summary><p>${text(l.walk.why)}</p></details>
${rest.length ? `<h2>On your own</h2>
<table><tr><th>Exercise</th><th>Where</th><th>Hint</th></tr>
${rest.map((e) => `<tr id="${e.id}"><td>${tick(e)}${esc(e.title)}<br><small>${esc(e.class)}, ${e.cwe}</small></td><td><a href="${esc(e.url)}">${esc(e.url)}</a></td><td><details><summary>Show</summary>${esc(e.hint)}</details></td></tr>`).join('\n')}</table>` : ''}
<h2>How to fix it</h2>
<p>${text(l.fix.text)}</p>
<p>Instead of:</p><pre>${esc(l.fix.bad)}</pre>
<p>Write:</p><pre>${esc(l.fix.good)}</pre>
<h2>Check yourself</h2>
<p>Answer first, then open.</p>
${l.quiz.map(([q, a]) => `<details><summary>${text(q)}</summary><p>${text(a)}</p></details>`).join('\n')}
<h2>Read more</h2>
<p><a href="${esc(l.url)}" rel="noreferrer">OWASP's own page on ${l.id}:2025</a> (on the internet)</p>
<p>${[near(LESSONS[at - 1], 'Previous'), '<a href="/learn">All lessons</a>', near(LESSONS[at + 1], 'Next')].filter(Boolean).join(' | ')}</p>`);
}

export const learnRoutes = [
  ['GET', '/learn', index],
  ['GET', /^\/learn\/(A\d\d)$/i, lesson],
];
