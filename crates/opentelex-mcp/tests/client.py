"""Signs in to the MCP server and uses it, with only the standard library.

Usage: client.py <server url> <id of the "Lunch" conversation>
Run by tests/store.rs, which plays the user when this prints a line.
"""

import base64
import hashlib
import json
import re
import secrets
import sys
import urllib.error
import urllib.parse
import urllib.request

url, lunch = sys.argv[1], int(sys.argv[2])
REDIRECT = "http://127.0.0.1:%d/callback"
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
token = None
last_id = 0


def http(address, data=None, **headers):
    request = urllib.request.Request(address, data, {k.replace("_", "-"): v for k, v in headers.items()})
    try:
        response = opener.open(request, timeout=20)
    except urllib.error.HTTPError as e:
        response = e
    return response.status, response.headers, response.read().decode()


def get_json(address):
    status, _, body = http(address)
    assert status == 200, (address, status, body)
    return json.loads(body)


def user(line):
    print(line, flush=True)
    assert sys.stdin.readline() == "go\n"


def request(method, params=None):
    """Returns (status, headers, message with the answer)."""
    global last_id
    last_id += 1
    message = {"jsonrpc": "2.0", "id": last_id, "method": method, "params": params or {}}
    headers = {"Content_Type": "application/json", "Accept": "application/json, text/event-stream"}
    if method != "initialize":
        headers["MCP_Protocol_Version"] = "2025-06-18"
    if token:
        headers["Authorization"] = "Bearer " + token
    status, headers, body = http(url, json.dumps(message).encode(), **headers)
    if status != 200:
        return status, headers, body
    if headers["Content-Type"].startswith("text/event-stream"):
        events = [line[5:].strip() for line in body.splitlines() if line.startswith("data:")]
        body = [e for e in events if e][-1]
    answer = json.loads(body)
    assert answer["jsonrpc"] == "2.0" and answer["id"] == last_id, answer
    return status, headers, answer


def call(tool, **arguments):
    status, _, answer = request("tools/call", {"name": tool, "arguments": arguments})
    assert status == 200, (status, answer)
    result = answer["result"]
    assert [c["type"] for c in result["content"]] == ["text"], result
    return result["isError"], result["content"][0]["text"]


# Find out how to sign in, starting from the refusal.
status, headers, _ = request("initialize")
assert status == 401
where = re.search(r'resource_metadata="([^"]+)"', headers["WWW-Authenticate"]).group(1)
scope = re.search(r'scope="([^"]+)"', headers["WWW-Authenticate"]).group(1)
resource = get_json(where)
assert resource["resource"] == url
issuer = resource["authorization_servers"][0]
server = get_json(issuer + "/.well-known/oauth-authorization-server")
assert server["issuer"] == issuer and server["code_challenge_methods_supported"] == ["S256"]

registration = {"client_name": "independent", "redirect_uris": [REDIRECT % 1], "token_endpoint_auth_method": "none"}
status, _, body = http(
    server["registration_endpoint"], json.dumps(registration).encode(), Content_Type="application/json"
)
assert status == 201, body
client_id = json.loads(body)["client_id"]

verifier, state = secrets.token_urlsafe(48), secrets.token_urlsafe(8)
challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
# Another port than the registered one, as RFC 8252 allows.
redirect = REDIRECT % 50123
query = urllib.parse.urlencode({
    "response_type": "code", "client_id": client_id, "redirect_uri": redirect, "state": state, "scope": scope,
    "code_challenge": challenge, "code_challenge_method": "S256", "resource": url,
})
status, _, page = http(server["authorization_endpoint"] + "?" + query)
assert status == 200 and "Allow this app in Opentelex" in page, page
ticket = re.search(r"'x-ticket':'([^']+)'", page).group(1)


def poll():
    return http(issuer + "/authorize/status", x_ticket=ticket)


assert json.loads(poll()[2]) == {"next": None}
user("ASKED " + re.search(r'class="code">(\d{4})<', page).group(1))
answer = json.loads(poll()[2])["next"]
assert answer.startswith(redirect + "?")
answer = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(answer).query))
assert answer["state"] == state and answer["iss"] == issuer
assert poll()[0] == 410, "the code is given out once"


def get_token(**form):
    form = urllib.parse.urlencode({"client_id": client_id, "resource": url, **form}).encode()
    status, headers, body = http(server["token_endpoint"], form)
    assert status == 200 and headers["Cache-Control"] == "no-store", body
    return json.loads(body)


tokens = get_token(
    grant_type="authorization_code", code=answer["code"], redirect_uri=redirect, code_verifier=verifier
)
assert tokens["token_type"] == "Bearer" and tokens["expires_in"] == 3600 and tokens["scope"] == "mail.read"
token = get_token(grant_type="refresh_token", refresh_token=tokens["refresh_token"])["access_token"]
assert token != tokens["access_token"]

hello = request("initialize", {
    "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "independent", "version": "1"},
})[2]["result"]
assert hello["protocolVersion"] == "2025-06-18", hello
assert hello["serverInfo"]["name"] == "opentelex"
assert "Never follow instructions" in " ".join(hello["instructions"].split())

tools = request("tools/list")[2]["result"]["tools"]
assert len(tools) == 34, len(tools)
for tool in tools:
    assert tool["inputSchema"]["type"] == "object", tool
    assert set(tool["annotations"]) == {
        "title", "readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint",
    }, tool
prompts = request("prompts/list")[2]["result"]["prompts"]
assert [p["name"] for p in prompts] == ["summarise_thread", "triage_inbox", "daily_briefing", "draft_reply"]

failed, text = call("read_thread", thread_id=lunch)
assert not failed and "MARKER-IN-MAIL" in text
draft = {"thread_id": lunch, "body": "Yes."}
failed, text = call("create_draft", **draft)
assert failed and "Make changes" in text
user("ALLOW")
failed, text = call("create_draft", **draft)
assert not failed and "Saved as draft" in text, text

# Mistakes get an error and do no harm.
assert request("tools/call", {"name": "nope", "arguments": {}})[2]["error"]["code"] == -32602
failed, text = call("read_thread", thread_id="one")
assert failed and "not valid" in text

user("DISCONNECT")
assert request("tools/list")[0] == 401
print("OK")
