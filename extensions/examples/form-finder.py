"""Gives your AI assistant a tool that lists the forms on a page and the fields in each."""

from html.parser import HTMLParser


class Forms(HTMLParser):
    def __init__(self):
        super().__init__()
        self.found = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "form":
            self.found.append({"action": attrs.get("action"), "method": attrs.get("method", "get"), "fields": []})
        elif tag in ("input", "select", "textarea") and self.found:
            field = {"name": attrs.get("name"), "type": attrs.get("type", tag), "value": attrs.get("value")}
            self.found[-1]["fields"].append(field)


def tool_list_forms(flow_id: int):
    """List the forms in the page of one flow: where each one goes, and its fields, hidden ones included."""
    page = hermaion.flow(flow_id).response
    forms = Forms()
    forms.feed(page.body if page else "")
    return forms.found
