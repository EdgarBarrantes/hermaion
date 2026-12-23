// What each screen is for, said to somebody who has never used a tool like this.
export type Guide = { what: string; steps: string[]; tip: string };

export const GUIDE: Record<'history' | 'intercept' | 'target' | 'repeater' | 'intruder' | 'decoder' | 'extensions' | 'settings', Guide> = {
  history: {
    what: 'Everything the browser sent, and what came back.',
    steps: ['Use the site in the browser Hermaion opened. Each request adds a row here.', 'Select a row to read the request and its response.', 'Found something interesting? Send it to Repeater to change it, or to Intruder to try many values.'],
    tip: 'Look for ids, names and prices in addresses and bodies: these are values you can change.',
  },
  intercept: {
    what: 'Stops a request on its way, so you can change it before the site sees it.',
    steps: ['Turn intercept on, then click something in the browser.', 'The request waits here. Edit it if you like.', 'Forward sends it on. Drop throws it away.'],
    tip: 'While this is on, pages in the browser seem to hang: they are waiting for you. Turn it off when you are done.',
  },
  target: {
    what: 'A map of the sites you visited, and the list of those you are testing.',
    steps: ['Browse the site, and its pages appear in the map.', 'Select a site and choose Add to scope.', 'Tick "In scope only" here or in History to hide everything else.'],
    tip: 'Scope is also the safety line for AI assistants: they can send requests only to sites on it.',
  },
  repeater: {
    what: 'Sends one request as often as you like, so you can change a value and compare the answers.',
    steps: ['Take a request from History.', 'Change one thing on the left, such as an id.', 'Press Send and read the answer on the right. ◀ and ▶ go through your earlier sends.'],
    tip: 'Change one thing at a time. Then you know what made the answer different.',
  },
  intruder: {
    what: 'Sends one request many times, with a different value each time.',
    steps: ['Take a request from History and mark the value to replace.', 'Add the values to try, one per line, or fill in a range of numbers.', 'Start the attack, then sort by status or length to find the answer that differs.'],
    tip: 'This can be many requests. Use it only on sites you are allowed to test, and set a delay if the site is slow.',
  },
  decoder: {
    what: 'Turns encoded text into something readable, and back. It also compares two texts.',
    steps: ['Paste a value, such as a cookie or a token.', 'Add a step: URL, Base64, JWT and so on. Each step reads the result of the one above.', 'Copy the result into Repeater.'],
    tip: 'Three parts separated by dots, starting with eyJ, are a JWT.',
  },
  extensions: {
    what: 'Small programs that teach Hermaion something new. You or your AI assistant can write one.',
    steps: ['Turn on secret-spotter, then browse the lab: it marks what gives a secret away.', 'Think of something you do by hand all the time, and describe it under Make one.', 'Give the request to your AI assistant, and turn on what it wrote.'],
    tip: 'For a surprise, turn on upside-down and reload a page.',
  },
  settings: {
    what: 'The certificate, AI assistants, limits, and rules that change traffic for you.',
    steps: ['Nothing here has to be changed to begin.', 'To use your own browser, set its proxy to the address below and install the certificate.', 'To let an AI assistant help, copy the command under MCP.'],
    tip: 'The browser Hermaion opens needs none of this. It is already set up.',
  },
};
