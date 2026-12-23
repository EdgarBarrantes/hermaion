// {idea}
//
// Save this file and Hermaion reloads it. Delete the parts you do not need.
// GUIDE.md, in the same folder, has everything you can use here.

// After every request: look at it, and mark what is interesting.
export function flow(flow) {
  console.log(flow.method, flow.url, flow.status);
  // if (flow.response?.body.includes('password')) flow.flag('mentions a password', 'red');
}

// Before a request leaves: change it.
// export function request(req) {
//   req.headers.set('X-Hello', 'Hermaion');
// }

// Before the browser gets a response: change it.
// export function response(res) {
//   res.body = res.body.replaceAll('Welcome', 'Beware');
// }

// Something your AI assistant can do.
// export const tools = {
//   count_words: {
//     description: 'Count the words in the response of a flow.',
//     input: { flow_id: 'number' },
//     async run({ flow_id }) {
//       const flow = await hermaion.flow(flow_id);
//       return flow.response.body.split(/\s+/).length;
//     },
//   },
// };
