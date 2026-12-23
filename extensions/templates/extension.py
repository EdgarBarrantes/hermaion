"""{idea}

Save this file and Hermaion reloads it. Delete the parts you do not need.
GUIDE.md, in the same folder, has everything you can use here.
"""


# After every request: look at it, and mark what is interesting.
def flow(flow):
    print(flow.method, flow.url, flow.status)
    # if flow.response and "password" in flow.response.body:
    #     flow.flag("mentions a password", "red")


# Before a request leaves: change it.
# def request(req):
#     req.headers["X-Hello"] = "Hermaion"


# Before the browser gets a response: change it.
# def response(res):
#     res.body = res.body.replace("Welcome", "Beware")


# Something your AI assistant can do.
# def tool_count_words(flow_id: int):
#     """Count the words in the response of a flow."""
#     return len(hermaion.flow(flow_id).response.body.split())
