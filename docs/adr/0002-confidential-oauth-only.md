# OAuth requires a client secret

Redmine 6.1 registers every OAuth application as confidential and allows only the authorization-code flow, so a "public client with PKCE only" does not exist there. A Connection therefore stores a client ID and client secret; PKCE S256 is sent as well. Redirects use a fixed loopback port because the Server matches the redirect address exactly.

Older Redmine has no OAuth at all, which is why API key stays as the second Auth mode.
