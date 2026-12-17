# Secrets and tokens
DevVM sessions need tokens, for example a Claude token for the login and a GitHub token for the push.
The guide shows how to store the tokens, how roboport keeps the tokens safe, and where the tokens go.

## Store the Claude token
1. Run the official Claude Code command:
   ```bash
   claude setup-token
   ```
   - The command opens the Anthropic login in your browser, then shows a token
   - The token is valid for one year and uses your Claude subscription
2. Store the token:
   ```bash
   roboport secret set claude
   ```
   - Paste the token, then push `enter`; the terminal does not show the token

roboport never runs a login for you, and never copies `~/.claude/.credentials.json`.

## Store the GitHub token (optional)
1. On GitHub, create a fine-grained personal access token
   - Give the token access to the repositories that the agents use, and to no others
   - Give "Contents: read and write" and "Pull requests: read and write" if the agents push and open pull requests
2. Store the token:
   ```bash
   roboport secret set github
   ```

## Where roboport stores a secret
- The file is `~/.local/share/roboport/secrets/<name>.cred`, with mode 0600 in a folder with mode 0700
- roboport encrypts the value with `systemd-creds`, with a key from your TPM chip and the host key of your machine
- roboport gives the value to `systemd-creds` through a pipe, so the value is never on a command line
- The plain value is never written to a disk

If `systemd-creds` is not available, roboport writes a plain file `<name>.plain` with mode 0600, and tells you.
`roboport secret ls` marks a secret without encryption with `(plain file)`.

## What the encryption protects
- A stolen disk, a backup or a copy of the file is useless without your TPM chip and your host key
- Other users on your machine cannot read the file

The encryption does not protect against a program that runs as your user on your machine.
That program can decrypt the file in the same way as roboport.
The same limit applies to the login file of Claude Code itself.

## Where a secret goes
1. When a DevVM starts, the runner decrypts the secrets (about 1 second) and keeps the values in memory only
2. The runner sends the values to that VM over vsock, a direct link between your machine and the VM
3. In the VM, a secret exists only as an environment variable of the programs, never as a file

The mapping from secret to variable is in `[devvm.secret_env]`; the default maps the secret `claude` to `CLAUDE_CODE_OAUTH_TOKEN`.

roboport never sends a secret to another machine.
Each runner uses the secrets of its own machine.

The full path of the Claude token:

```mermaid
sequenceDiagram
    participant You
    participant C as claude setup-token
    participant S as roboport secret set
    participant F as claude.cred file
    participant R as runner
    participant VM
    You->>C: run the command, log in
    C-->>You: token
    You->>S: paste the token
    S->>F: systemd-creds encrypt (TPM and host key)
    Note over R: a DevVM session starts
    R->>F: systemd-creds decrypt
    R->>VM: token over vsock, kept in memory only
    VM->>VM: CLAUDE_CODE_OAUTH_TOKEN for each program
```

## The GitHub token is special
The VM never gets the real GitHub token.
- The VM gets a fake token in `GH_TOKEN` and `GITHUB_TOKEN`, and a git setting that uses the fake token
- The egress proxy swaps the fake token for the real token, but only on allowed requests
- The allowed requests are the push to the session repository, git fetches, API reads, API writes to the session repository, and GraphQL queries
- A GraphQL request with a mutation goes without a token, because a mutation names objects by id and the proxy cannot limit it to the session repository
  - `gh pr create` uses a mutation, so it fails in the VM; use `gh api repos/OWNER/REPO/pulls` instead
- All other requests go without a token

For GitHub, the proxy must read the HTTPS traffic, so each VM gets its own short-lived certificate authority.
The proxy uses the authority for `github.com` and `api.github.com` only.
The private key of the authority stays in the memory of the runner.

The token swap for one request:

```mermaid
sequenceDiagram
    participant A as git or gh in the VM
    participant P as egress proxy
    participant G as github.com
    A->>P: request with the fake token
    P->>P: check the request: push to the session repo, fetch, API read, ...
    alt allowed request
        P->>G: same request with the real token
    else other request
        P->>G: same request with no token
    end
    G-->>A: answer
```

## Manage secrets
```bash
roboport secret ls
roboport secret rm github
roboport secret set claude
```

- `set` replaces the old value
- A change applies to new DevVM sessions; running VMs keep the old value

## Rules for safe use
- Keep the network allowlist small, because the agent can read its own Claude token and can send the token to the allowed domains
- Use a fine-grained GitHub token with few repositories
- Do not share a token or a runner with another person; a Claude token belongs to the subscription of the person who made the token

## Anthropic terms
Your use of Claude Code in roboport follows the Anthropic terms of your own plan:
- Pro or Max: the [Consumer Terms](https://www.anthropic.com/legal/consumer-terms)
- Team, Enterprise or API: the [Commercial Terms](https://www.anthropic.com/legal/commercial-terms)
- All plans: the [Usage Policy](https://www.anthropic.com/legal/aup)
- All plans: the [Claude Code legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance)

The points that apply most to roboport:
- The token from `claude setup-token` belongs to the subscription of the person who made the token
  - Do not share the token, and do not share a runner with other people
- The plan limits assume ordinary individual use, so many agents in parallel can hit rate limits
- roboport runs the unmodified `claude` program, and sends the token only to your own VMs
  - The roboport authors never receive your token, so the Anthropic terms above are an agreement between you and Anthropic only

roboport has no connection to Anthropic.
