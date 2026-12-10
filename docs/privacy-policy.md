GRAVIX DOWNLOADER - PRIVACY POLICY

Effective date: 10 December 2026

Gravix Downloader ("Gravix", "the app") is a desktop download manager that runs
on your computer. This policy explains what information the app handles and
where it goes. In short: Gravix has no accounts, no telemetry, no analytics and
no servers of its own. Your data stays on your computer.


1. INFORMATION GRAVIX DOES NOT COLLECT

Gravix does not collect, sell or share personal information with its authors
or with any third party. It does not include advertising, crash reporting,
usage analytics or tracking of any kind, and it never asks you to create an
account.


2. INFORMATION STORED ON YOUR COMPUTER

To do its job, Gravix keeps the following data locally, in your user profile
(on Windows: %LOCALAPPDATA%\gravix\GravixDownloader\data):

  - Your download list: web addresses (URLs), file names, save locations,
    sizes, progress and status.
  - Your settings: network choices, speed and data limits, schedules and
    queue rules, theme and language.
  - An encryption key the app generates for protecting its own files.
  - A crash report, written only if the app crashes, to help troubleshooting.

Login cookies that you or the browser extension supply for a download are
kept in memory only while the app is running and are never written to disk.

This data never leaves your computer unless you copy it somewhere yourself.
Uninstalling Gravix leaves this folder in place so you do not lose your
history; delete the folder to remove all of it.


3. NETWORK CONNECTIONS THE APP MAKES

  - Downloads. Gravix connects to the servers hosting the files you ask it to
    download. Those servers see your IP address(es) and the request, exactly
    as they would if you downloaded the file in a browser. When Gravix splits
    a download across several networks, each server sees the address of each
    network used.
  - Network health checks. To tell whether each network (Wi-Fi, Ethernet,
    mobile hotspot, etc.) is online, Gravix sends a small request to
    connectivitycheck.gstatic.com, a connectivity-check service operated by
    Google. Google's own privacy policy applies to that request. No personal
    data is included in it.
  - Torrents. If you add a torrent or magnet link, Gravix connects to trackers
    and other peers in the BitTorrent network. Those peers and trackers can see
    your IP address and which torrent you are sharing; this is how BitTorrent
    works.

Gravix makes no other connections.


4. THE BROWSER EXTENSION

The optional Gravix browser extension lets you send a link from your browser
to the app. When you use it, the extension reads the link and the cookies your
browser holds for that site, and sends them only to the Gravix app on the same
computer (http://127.0.0.1:17892). Nothing is sent to the internet or to the
authors of Gravix. The extension stores only its own settings in your browser.


5. CHILDREN

Gravix is a general-purpose tool and does not knowingly collect any
information from anyone, including children.


6. CHANGES TO THIS POLICY

If this policy changes, the new version will be published with the next
release of Gravix and in the project repository, with a new effective date.


7. CONTACT

Questions about this policy can be raised by opening an issue at
https://github.com/devbibash/Gravix/issues
