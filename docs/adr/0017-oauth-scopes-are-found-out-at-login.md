# OAuth scopes are found out at login, not typed by the user

A user does not know which scopes an OAuth application has, and Redmine does not say: the list is on an administrator's page only, a request naming one scope the application lacks is refused as a whole (`invalid_scope`, on Redmine's own page, so the loopback never hears of it), and a request naming none gets the public permissions only, without `view_issues`. The old default of three scopes was therefore wrong for most applications.

A Connection without a scope list is **automatic**. The login reads `/.well-known/oauth-authorization-server` (RFC 8414) under the Connection's address. When the Server publishes an authorization endpoint of its own that is not `/oauth/authorize`, we take it for one that narrows the request to what the application has (the RedmineUP Agent plugin's `/mcp/authorize` does) and ask it for `scopes_supported` plus the permissions of core Redmine. An endpoint on another origin is ignored.

Without such an endpoint the user chooses: an administrator logs in from the application page, whose Authorize link carries every scope of the application, or the user pastes the list from the administrator. We do not fall back to a smaller set silently. A list that worked is kept with the Connection; the choice of the application page is not. Logging in again with `l` offers to forget the list, as `--scopes auto` does.

- `admin` is never asked for automatically: for a Redmine administrator it makes the token an administrator's. It comes only from an explicit list or the application page, and is then pointed out.
- Granted scopes are what the token response says. They are stored with the tokens and shown in Connections and `auth status`. A refresh does not widen them: new scopes of the application need a new login.
- The old default (`view_issues edit_issues add_issue_notes`) in a saved Connection means automatic, since nobody chose it. A list given by the user is saved sorted, so it never looks like that default.
- Permissions of plugins that neither list names are not requested.

Rejected: probing scopes one by one (every probe needs the user's browser session, and the answer stays on Redmine's page); changing the Server (the client must work with a Redmine we do not control).
