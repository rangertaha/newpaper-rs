# Security

## Supported versions

Fixes go into the latest release.

## Intended use

newspaper downloads pages from news sites. By default the command line
tool and newspaperd honor robots.txt, refuse hosts on private networks
(`allow_private_hosts`), and newspaperd crawls each site at most every 10
minutes. Keep it that way for sites you do not run, and set a `user_agent`
that says who you are when you crawl at any scale.

## Things to know

* newspaperd's gRPC interface has no authentication. It listens on
  127.0.0.1 by default; do not expose it on a network.
* `newspaper mcp` runs with your permissions and lets the connected agent
  download pages and change the article database and the learned profiles.
  Connect agents you trust.
* Reviews and cleaning rules change how sites are parsed. Regular
  expressions and CSS selectors in them are checked before they are kept.
* The systemd unit runs newspaperd as a dynamic user with a read-only
  system, no home directories and private /tmp.

## Reporting a vulnerability

Please report security issues privately. Do not open a public issue.

Use GitHub's private vulnerability reporting on this repository: go to the
Security tab and choose "Report a vulnerability". That opens a private
advisory only the maintainer can see.

I will look at the report and reply as soon as I can. Once a fix is out I
will credit you in the advisory if you want.
