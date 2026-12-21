// What the OAuth side of an install looks like: its scope, the sign-in
// cookie, and which authorization URLs /oauth/start may send a browser to.

import { Refused } from "./jose.js";

// The scope every install asks for: the user's comail mailbox space and
// uploading outgoing messages. Kept the same as crates/server's `scope()` until
// the app asks for its own (it must ask for this or less).
export const SCOPE =
  "atproto blob:message/rfc822 space:email.atmos.mailbox?skey=primary" +
  [
    "email.atmos.message",
    "email.atmos.messageStateRevision",
    "email.atmos.messageStateOperation",
    "email.atmos.folderRevision",
    "email.atmos.folderOperation",
    "email.atmos.submissionIntent",
  ]
    .map((c) => `&collection=${c}`)
    .join("") +
  "&action=read&action=create";

export const COOKIE = "__Host-narwhal-signin";
// The PDS's authorization endpoint with a pushed request for this install,
// exactly as the app builds it: https, `client_id` and `request_uri`, nothing
// else. Anyone can register an install and sign a URL, so this keeps a start
// link from leading anywhere but an authorization request for its own client.
export function authorizationUrl(value, clientId) {
  let target;
  try {
    target = new URL(value);
  } catch {
    throw new Refused("bad authorization URL");
  }
  const params = [...target.searchParams.keys()].sort().join(",");
  if (
    typeof value !== "string" ||
    value.length > 2048 ||
    target.protocol !== "https:" ||
    target.username ||
    target.password ||
    target.hash ||
    params !== "client_id,request_uri" ||
    target.searchParams.get("client_id") !== clientId ||
    !target.searchParams.get("request_uri").startsWith("urn:ietf:params:oauth:request_uri:")
  ) {
    throw new Refused("bad authorization URL");
  }
  return target.href;
}
