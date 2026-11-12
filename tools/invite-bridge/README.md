# Optional HTTPS invitation bridge

This static page is **not** an API or an invite-preview endpoint. It routes a
human-readable `https://YOUR-DOMAIN/invite/Community` link to
`postline://invite/Community`. The Postline desktop app displays the actual
server preview and requires explicit confirmation before joining.

A public HTTPS domain and TLS certificate are required. No domain is assumed
by this patch. Deploy `index.html`, `bridge.css`, `bridge.js` under `/invite/`
and configure the web server to serve `index.html` for identifiers. Example
nginx **inside the appropriate HTTPS server block**:

```nginx
location /invite/ {
    root /var/www/postline; # place files in /var/www/postline/invite/
    try_files $uri $uri/ /invite/index.html;
}
```

The page does not verify whether an invite exists; the Postline API does that
when the user opens it. The HTTPS link should only be advertised after this
bridge is hosted and tested. Avoid redirecting immediately on page load, which
can trigger unwanted protocol prompts and remove the user's opportunity to
review the destination.
