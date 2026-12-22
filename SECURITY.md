# Security

## What to expect

Rustium is experimental. It runs untrusted scripts **without a sandbox**, in one process, and nobody has audited it. Don't use it for banking, passwords or anything private.

Only the newest commit on `main` gets fixes.

## Reporting a problem

Please report privately: open the **Security** tab of this repository and choose **Report a vulnerability**. If that button is missing, open an issue that asks for a private contact, without details of the problem.

Useful things to include:

- what an attacker could do
- a page or script that shows it
- the commit you tested

## What counts

- memory errors that a web page can cause
- reading data of another origin, or files of the computer
- accepting a certificate that should be refused
- running programs or writing files

The missing sandbox itself is known. A page that only makes the browser slow, freeze or crash is an ordinary bug, so an ordinary issue is fine.
