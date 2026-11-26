# Security Policy

## Supported versions

Security fixes are made for the latest release of dumpveil. Please upgrade before reporting.

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

Report it privately through GitHub: [open a security advisory](https://github.com/celaldrg/dumpveil/security/advisories/new).
Include what you found, how to reproduce it and what impact you expect.

You can expect an acknowledgement within a few days. Once the issue is confirmed, a fix is released
and the advisory is published with credit to you, unless you prefer to stay anonymous.

## Scope notes

dumpveil handles sensitive data, so these count as security issues:

- a value that a configured rule should rewrite but that reaches the output unchanged
- `verify` reporting a dump as clean while it still contains real emails, card numbers, IBANs or keys
- any way to recover original values from the output without the secret key
