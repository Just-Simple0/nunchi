# Security policy

## Reporting a problem

Report it privately through [GitHub's private vulnerability reporting](https://github.com/Just-Simple0/nunchi/security/advisories/new). Please don't open a public issue for it. English and Korean are both fine.

Include the nunchi version (`nunchi --version`), the macOS version, the assistant and route involved, and the steps to reproduce it. Remove tokens, cookies and private conversations first.

nunchi is maintained by one person, so there is no guaranteed response time.

## Supported versions

Only the [latest release](https://github.com/Just-Simple0/nunchi/releases/latest) gets security fixes.

## Useful reports

- Someone on the internet reaching tasks or replies through a public URL without the right token
- A website or another macOS user reaching the dashboard or the daemon
- An assistant's reply being executed, or escaping the marked untrusted block that MCP clients see
- An approval being answered, or a route turned back on, without a person confirming it
- Tokens or cookies ending up in the history, logs or error messages

## Known limits

These are documented design limits, not vulnerabilities:

- Programs running as your own macOS user can reach the daemon and read nunchi's Keychain items while the Keychain is unlocked.
- Prompts and replies are stored unencrypted, readable only by your macOS user.
- Any agent you connect over MCP can read the history of every assistant in this nunchi home and send tasks. Approval details are left out and long texts are cut. Connect only tools you trust.
- Turning a blocked route back on asks for `yes` in a terminal. That prevents accidents, and the MCP tools can't do it, but any program running as your user, an agent with a shell included, can answer it. Blocks apply to one nunchi home, not to the account.
- The Dots bridge runs restricted, but it can still read your files outside the nunchi home and use the network.
- Release binaries are not signed or notarized by Apple.

The results of the January 2027 security review, whose fixes are in 0.3.3, are in [docs/security-review-0.3.2.md](docs/security-review-0.3.2.md) (Korean). See the [README](README.md#before-you-start) for details. For problems in an assistant itself, contact its maker.
