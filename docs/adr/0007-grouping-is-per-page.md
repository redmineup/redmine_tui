# Group counts cover only the current page

Redmine's REST API returns no group totals. We group the loaded page and ask the Server to sort by the group field first so groups are contiguous, but a group can continue on the next page and its count is "on this page". The alternative was loading every page of a query to count properly, which is unbounded on large Servers and slow.
