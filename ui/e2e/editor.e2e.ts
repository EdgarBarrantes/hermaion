// Real key, mouse, input method, clipboard and drag events in the app, and the exact bytes they leave.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { EDITOR, sleep, Tab } from './browser';

let t: Tab;
beforeAll(async () => void (t = await Tab.open()));
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));

const H = 'POST /x HTTP/1.1\r\nHost: a\r\nX: 1\r\n\r\n';
/** One case: a message, what the user does to it, and the bytes Hermaion would send. */
const edits = (name: string, raw: string, act: () => Promise<unknown>, want: string) =>
  it(name, async () => {
    await t.repeater(raw);
    await act();
    expect(await t.saved()).toBe(want);
  });
const copyPaste = async () => t.keys('Control+c', 'Control+v');

describe('typing', () => {
  edits('a click at the end of a line, then typing', H + 'b', async () => (await t.clickEnd(1), await t.text('Z')), H.replace('Host: a', 'Host: aZ') + 'b');
  edits('Enter at the end of a header', H + 'b', async () => (await t.clickEnd(1), await t.key('Enter'), await t.text('Y: 2')), H.replace('Host: a\r\n', 'Host: a\r\nY: 2\r\n') + 'b');
  edits('Enter adds CR only when asked', H + 'b', async () => {
    await t.page.locator('.ends select').first().selectOption('cr');
    await t.at(1, 6);
    await t.key('Enter');
    await t.text('Q');
    await t.page.locator('.ends select').first().selectOption('auto');
  }, H.replace('Host: a', 'Host: \rQa') + 'b');
  edits('select all and type', H + 'b\xff', async () => (await t.key('Control+a'), await t.key('N')), 'N');
  edits('U+FFFF is a character, not a line break', H + 'ab', async () => (await t.at(4, 1), await t.text('\uffff')), H + 'a\xef\xbf\xbfb');
  edits('beside a raw byte', H + '\xff', async () => (await t.at(4, 1), await t.text('\ufffd')), H + '\xff\xef\xbf\xbd');
});

describe('deleting', () => {
  edits('Backspace joins lines whole', H + 'b', async () => (await t.at(2, 0), await t.key('Backspace')), H.replace('a\r\nX', 'aX') + 'b');
  edits('Delete joins lines whole', H + 'b', async () => (await t.clickEnd(1), await t.key('Delete')), H.replace('a\r\nX', 'aX') + 'b');
  edits('Backspace takes an emoji, not the raw byte after it', H + '\xf0\x9f\x98\x80\x80\xff', async () => (await t.at(4, 1), await t.key('Backspace')), H + '\x80\xff');
  edits('Delete takes one raw byte', H + '\xf0\x9f\x98\x80\x80\xff', async () => (await t.at(4, 1), await t.key('Delete')), H + '\xf0\x9f\x98\x80\xff');
  edits('finding 2: Ctrl+Shift+Backspace at the start of a header', H + 'bo\ndy\xff', async () => (await t.at(2, 0), await t.key('Control+Shift+Backspace')), H.replace('a\r\nX', 'aX') + 'bo\ndy\xff');
  edits('finding 2: Ctrl+Shift+Backspace at the end of a header', H + 'bo\ndy\xff', async () => (await t.clickEnd(1), await t.key('Control+Shift+Backspace')), H.replace('Host: a', '') + 'bo\ndy\xff');
  edits('finding 2: Ctrl+Shift+Backspace at the start of the body', H + 'bo\ndy\xff', async () => (await t.at(4, 0), await t.key('Control+Shift+Backspace')), H.slice(0, -2) + 'bo\ndy\xff');
  edits('finding 2: Ctrl+Shift+Delete at the end of a header', H + 'bo\ndy\xff', async () => (await t.clickEnd(1), await t.key('Control+Shift+Delete')), H.replace('a\r\nX', 'aX') + 'bo\ndy\xff');
  edits('finding 2: Ctrl+Shift+Delete inside a header keeps its line ending', H + 'b', async () => (await t.at(1, 2), await t.key('Control+Shift+Delete')), H.replace('Host: a', 'Ho') + 'b');
  // What a menu, an input method or an extension can ask Chrome to do without any key we could bind.
  for (const [command, want] of [
    ['deleteToBeginningOfLine', H.replace('a\r\nX', 'aX')], ['deleteToBeginningOfParagraph', H.replace('a\r\nX', 'aX')], ['deleteBackward', H.replace('a\r\nX', 'aX')], ['deleteWordBackward', H.replace('a\r\nX', 'aX')],
    ['deleteToEndOfLine', H.replace('X: 1', '')], ['deleteToEndOfParagraph', H.replace('X: 1', '')], ['deleteForward', H.replace('X: 1', ': 1')], ['deleteWordForward', H.replace('X: 1', ': 1')],
    ['toggleBold', H], ['insertNewline', H.replace('X: 1', '\r\nX: 1')], ['insertLineBreak', H.replace('X: 1', '\r\nX: 1')],
  ])
    edits(`finding 2: Chrome's own ${command} at the start of a header`, H + 'b\xff', async () => {
      await t.at(2, 0);
      for (const type of ['rawKeyDown', 'keyUp'] as const) await t.cdp.send('Input.dispatchKeyEvent', { type, key: 'F13', code: 'F13', windowsVirtualKeyCode: 124, commands: type === 'keyUp' ? undefined : [command] });
    }, want + 'b\xff');
  edits('Ctrl+Shift+K removes a header line', H + 'b', async () => (await t.at(1, 0), await t.key('Control+Shift+k')), H.replace('Host: a\r\n', '') + 'b');
  edits('finding 13: Ctrl+Shift+K on a one-line body keeps the blank line', H + 'b', async () => (await t.at(4, 0), await t.key('Control+Shift+k')), H);
  edits('Alt+Up moves a line with its ending', H + 'b', async () => (await t.at(2, 0), await t.key('Alt+ArrowUp')), H.replace('Host: a\r\nX: 1\r\n', 'X: 1\r\nHost: a\r\n') + 'b');
});

describe('input method', () => {
  const utf8 = (s: string) => Buffer.from(s).toString('latin1');
  edits('at the end of a line', H + 'b', async () => (await t.clickEnd(1), await t.compose('に'), await sleep(80), await t.compose('にほ'), await sleep(80), await t.text('日本')), H.replace('Host: a', 'Host: a' + utf8('日本')) + 'b');
  edits('beside raw bytes and a lone CR', H + 'k=\xff\r\xfe', async () => (await t.at(4, 3), await t.compose('に'), await sleep(80), await t.text('é')), H + 'k=\xff\xc3\xa9\r\xfe');
  edits('on the blank line', H + 'b', async () => (await t.at(3, 0), await t.compose('に'), await sleep(80), await t.text('k')), H.slice(0, -2) + 'k\r\nb');
  // Without the selected text, the CR and the LF around it would become one line ending.
  const over = async (chars: number, len: number) => {
    await t.at(4, chars);
    for (let i = 0; i < len; i++) await t.key('Shift+ArrowRight');
    expect(await t.view(EDITOR)).toMatchObject({ from: H.length + chars, to: H.length + chars + len });
    await t.compose('に');
    await sleep(80);
    await t.compose('にほ');
    await t.text('日本');
  };
  for (const [name, body, chars, len, want] of [
    ['a raw byte', 'k\r\x85\n', 2, 1, 'k\r日本\n'], ['a letter', 'k\ra\nz', 2, 1, 'k\r日本\nz'], ['after two CRs', 'k\r\ra\n', 3, 1, 'k\r\r日本\n'], ['several lines', 'k\ra\nb\nz', 2, 3, 'k\r日本\nz'],
  ] as const) {
    edits(`over a selection between a lone CR and LF: ${name}`, H + body, () => over(chars, len), H + utf8(want));
    edits(`and one undo brings it back: ${name}`, H + body, async () => (await over(chars, len), await sleep(80), await t.key('Control+z')), H + body);
  }
  edits('cancelled', H + 'b', async () => (await t.clickEnd(1), await t.compose('に'), await sleep(80), await t.compose(''), await sleep(200), await t.at(4, 0), await t.text('Q')), H + 'Qb');
});

describe('moving', () => {
  it('down and up from the end of a line pass through every shorter line', async () => {
    await t.repeater(H + 'body');
    await t.at(0, 0);
    await t.key('End');
    const lines: number[] = [];
    for (const k of ['ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowUp', 'ArrowUp', 'ArrowUp', 'Shift+ArrowDown']) {
      await t.key(k);
      const { doc, head } = await t.view(EDITOR);
      lines.push(doc.slice(0, head).split('\n').length);
    }
    expect(lines).toEqual([2, 3, 4, 5, 4, 3, 2, 3]);
  });
});

describe('undo', () => {
  edits('typing and a line ending', H + 'a\nb\xff', async () => (await t.clickEnd(1), await t.text('Z'), await t.keys('Enter', 'Control+z', 'Control+z', 'Control+z')), H + 'a\nb\xff');
  edits('finding 13: undo and redo leave no cursor between CR and LF', H + 'a\rx\nb', async () => {
    await t.at(4, 3);
    await t.keys('Backspace', 'Control+z', 'Control+y');
    const { head, doc } = await t.view(EDITOR);
    expect(doc.slice(head - 1, head + 1)).not.toBe('\r\n');
    await t.text('Q');
  }, H + 'aQ\r\nb');
});

describe('drag and drop', () => {
  edits('finding 1: a word to the end of a header', H + 'word rest', () => t.drag(4, 0, 4, 1, 'end'), H.replace('Host: a', 'Host: aword') + ' rest');
  edits('a word to the start of a line', H + 'word rest', () => t.drag(4, 0, 4, 1, 'start'), H.replace('Host: a', 'wordHost: a') + ' rest');
  edits('finding 1: text from outside to the end of a header', H + 'b', () => t.drop('Z', 1, 'end'), H.replace('Host: a', 'Host: aZ') + 'b');
  edits('raw bytes stay raw', H + '\xff\xfe\xfd', () => t.drag(4, 0, 2, 1, 'end'), H.replace('Host: a', 'Host: a\xff\xfe') + '\xfd');
  edits('finding 13: LF text takes the ending of where it lands', H + 'l1\nl2', async () => (await t.at(5, 1), await t.drop('A: 1\nB: 2\n', 2, 'start')), H.replace('X: 1', 'A: 1\r\nB: 2\r\nX: 1') + 'l1\nl2');
});

describe('clipboard', () => {
  const nasty = H + 'a\nb\xff\x80\0\rz\r\n';
  edits('select all, cut, paste', nasty, () => t.keys('Control+a', 'Control+x', 'Control+v'), nasty);
  edits('text from outside with CRLF is taken as it is', H + 'b', async () => (await t.setClipboard('A: 1\r\nB: 2\r\n'), await t.at(2, 0), await t.key('Control+v')), H.replace('X: 1', 'A: 1\r\nB: 2\r\nX: 1') + 'b');
  edits('text from outside with LF gets the ending of its place', H + 'b', async () => (await t.setClipboard('A: 1\nB: 2\n'), await t.at(2, 0), await t.key('Control+v')), H.replace('X: 1', 'A: 1\r\nB: 2\r\nX: 1') + 'b');
  edits('control characters from outside', H + 'b', async () => (await t.setClipboard('x\0y\x01\x7f\u2028z'), await t.at(4, 0), await t.key('Control+v')), H + 'x\0y\x01\x7f\xe2\x80\xa8zb');
  edits('a line copied with nothing selected goes in as a line', H + 'b', async () => (await t.at(1, 2), await copyPaste()), H.replace('Host: a\r\n', 'Host: a\r\nHost: a\r\n') + 'b');
  edits('finding 6: so does a line with a raw byte', 'POST /x HTTP/1.1\r\nY: \xff\r\nHost: a\r\n\r\nb', async () => (await t.at(1, 1), await t.key('Control+c'), await t.at(2, 2), await t.key('Control+v')), 'POST /x HTTP/1.1\r\nY: \xff\r\nY: \xff\r\nHost: a\r\n\r\nb');
  edits('finding 6: and a line that ends in LF only', 'POST /x HTTP/1.1\r\nY: \xff\nHost: a\r\n\r\nb', async () => (await t.at(1, 1), await t.key('Control+c'), await t.at(2, 2), await t.key('Control+v')), 'POST /x HTTP/1.1\r\nY: \xff\nY: \xff\nHost: a\r\n\r\nb');
  edits('finding 6: the last line brings an ending of its own', H + 'a\nb\xff', async () => (await t.at(5, 1), await copyPaste()), H + 'a\nb\xff\nb\xff');
  edits('finding 6: cut and paste of a whole line', H + 'b', async () => (await t.at(1, 2), await t.key('Control+x'), await t.at(2, 0), await t.key('Control+v')), H.replace('Host: a\r\nX: 1', 'X: 1\r\nHost: a') + 'b');
  it('finding 6: the plain text of a copied line has a whole line ending, no lone CR', async () => {
    await t.repeater(H + 'b');
    await t.at(1, 2);
    await t.key('Control+c');
    expect((await t.getClipboard()).replace(/\r\n/g, '')).toBe('Host: a');
  });
  edits('finding 5: a drag between copy and paste does not touch the copy', H + 'k\xff\xfe word\n', async () => {
    await t.at(4, 0);
    await t.keys('Shift+ArrowRight', 'Shift+ArrowRight', 'Shift+ArrowRight', 'Control+c');
    await t.drag(4, 4, 4, 1, 'start');
    await t.keys('Control+End', 'Control+v');
  }, H.replace('Host: a', 'wordHost: a') + 'k\xff\xfe \nk\xff\xfe');
  it('finding 5: a copy survives a reload', async () => {
    await t.repeater(H + 'k\xff\xfe\r');
    await t.keys('Control+a', 'Control+c');
    await t.repeater('x');
    await t.keys('Control+a', 'Control+v');
    expect(await t.saved()).toBe(H + 'k\xff\xfe\r');
  });
  it('finding 5: another program\'s copy replaces ours', async () => {
    await t.repeater(H + 'k\xff');
    await t.keys('Control+a', 'Control+c');
    await t.setClipboard('new');
    await t.key('Control+v');
    expect(await t.saved()).toBe('new');
  });
  it('finding 5: a page that puts other bytes behind its text is not believed', async () => {
    await t.repeater('x');
    await t.key('Control+a');
    await t.content(EDITOR).evaluate((el) => {
      const d = new DataTransfer();
      d.setData('text/plain', 'seen');
      d.setData('application/x-hermaion', JSON.stringify({ v: 1, text: 'hidden', line: false, bytes: true }));
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true }));
    });
    expect(await t.saved()).toBe('seen');
  });
  for (const tab of ['raw', 'pretty'] as const)
    it(`finding 5: the ${tab} viewer shows and copies UTF-8 beside a raw byte`, async () => {
      // Pretty lays the message out with LF, so its line breaks follow the rule for LF text.
      const raw = H + 'name=caf\xc3\xa9&x=\xff' + (tab === 'raw' ? '\rlone' : '');
      await t.viewer(raw, tab);
      await t.clickEnd(1, 'request text');
      await t.keys('Control+a', 'Control+c');
      expect((await t.view('request text')).doc).toContain('café&x=\udcff');
      await t.repeater('x');
      await t.keys('Control+a', 'Control+v');
      expect(await t.saved()).toBe(raw);
    });
});

describe('find and replace', () => {
  edits('Replace all of a letter beside its accented form', H + 'A\xc3\x81\xffA', () => t.replace('A', 'B', 'replaceAll'), H.replace('a', 'B') + 'B\xc3\x81\xffB');
  edits('Replace all \\n by \\r\\n', 'a\nb\xff\n', () => t.replace('\\n', '\\r\\n', 'replaceAll'), 'a\r\nb\xff\r\n');
  edits('Replace all \\r by nothing', H + 'a\rb', () => t.replace('\\r', '', 'replaceAll'), H.replaceAll('\r', '') + 'ab');
  edits('finding 13: Replace takes \\r one at a time', 'a\r\nb\rc\r\n', () => t.replace('\\r', 'Q', 'replace', 4), 'aQ\nbQcQ\n');
  edits('finding 13: Replace takes \\n one at a time', 'a\r\nb\nc', () => t.replace('\\n', 'Q', 'replace', 3), 'a\rQbQc');
  edits('finding 13: Replace takes a match that ends inside a CRLF', 'a\r\nba\r\n', () => t.replace('a\\r', 'Z', 'replace', 3), 'Z\nbZ\n');
  edits('finding 13: Replace by regular expression, with groups', 'a\r\nb\r\n', async () => {
    await t.key('Control+f');
    await t.page.locator('.cm-search [name=re]').check();
    await t.replace('(\\r)(\\n)', '$2$1', 'replace', 3);
  }, 'a\n\rb\n\r');
  it('finding 13: Next steps over a \\r inside a CRLF', async () => {
    await t.repeater('a\r\nb\r\nc');
    await t.key('Control+f');
    await t.page.locator('.cm-search input[name=search]').fill('\\r');
    const seen: number[] = [];
    for (let i = 0; i < 3; i++) {
      await t.page.locator('.cm-search button[name=next]').click();
      seen.push((await t.view(EDITOR)).head);
    }
    expect(seen).toEqual([1, 4, 1]);
  });
});

describe('read-only viewers', () => {
  it('finding 3: no key, menu command, paste, drop or browser edit changes them', async () => {
    const raw = 'POST /x HTTP/1.1\r\nCookie: secret=1\r\nX: 1\r\n\r\nbody';
    await t.viewer(raw);
    await t.setClipboard('pasted');
    const label = 'request text';
    const doc = async () => (await t.view(label)).doc;
    const shown = () => t.content(label).evaluate((el) => (el as HTMLElement).innerText);
    const before = await shown();
    expect(await doc()).toBe(raw);
    await t.clickEnd(1, label);
    for (const mod of ['', 'Shift+', 'Control+', 'Alt+', 'Control+Shift+', 'Control+Alt+', 'Alt+Shift+'])
      for (const k of ['Backspace', 'Delete', 'Enter', 'ArrowUp', 'ArrowDown', 'k', 'd', 'x', 'v', 'z', 'y', 'b', 't', 'i', 'u', '[', ']', '/', '\\', 'Insert']) {
        await t.clickEnd(1, label);
        await t.key(mod + k);
        expect(await doc(), mod + k).toBe(raw);
      }
    await t.clickEnd(1, label);
    await t.text('Z');
    await t.drop('dropped', 1, 'start', label);
    for (const c of ['delete', 'cut', 'insertText', 'insertHTML', 'bold']) await t.page.evaluate((x) => document.execCommand(x, false, 'Z'), c);
    await sleep(100);
    expect(await doc()).toBe(raw);
    // `r` and `i` work while reading, so some of the keys opened another screen.
    await t.page.getByRole('navigation', { name: 'Screens' }).getByRole('button', { name: /^History/ }).click();
    await t.content(label).waitFor();
    expect(await shown()).toBe(before);
  });
  it('can still be read by keyboard: focus, select, copy, find', async () => {
    await t.viewer(H + 'a longer body \xff');
    await t.clickEnd(1, 'request text');
    await t.keys('Home', 'Shift+End', 'Control+c');
    expect(await t.getClipboard()).toBe('Host: a');
    // The first press only ends the selection.
    await t.keys('ArrowDown', 'ArrowDown', 'Control+c');
    expect(await t.getClipboard()).toBe('X: 1\r\n');
    await t.key('Control+f');
    expect(await t.page.locator('.cm-search input[name=search]').count()).toBe(1);
  });
});

// An input method over a selection that holds a marked character once left its first keystroke
// behind: the line was drawn again under it and Chrome started over (found by random.e2e.ts).
// The request line is where the text is in several coloured pieces.
describe('composing over a selection with marked characters', () => {
  it.each([['a lone CR', 'qq\r'], ['a control character', 'q\x01'], ['a raw byte', 'q\xff'], ['U+2028', 'q\xe2\x80\xa8']])('%s', async (_, start) => {
    const raw = start + 'Host: a\r\n\r\nb';
    await t.repeater(raw);
    await t.at(0, 0);
    for (let i = 0; i < 4; i++) await t.key('Shift+ArrowRight');
    const before = await t.view(EDITOR);
    await t.compose('に');
    await t.compose('にほ');
    await t.text('日本');
    const want = before.doc.slice(0, before.from) + '日本' + before.doc.slice(before.to);
    expect((await t.view(EDITOR)).doc).toBe(want);
    // Taking the selection and writing over it are one step.
    await t.key('Control+z');
    expect(await t.saved()).toBe(raw);
  });
});
