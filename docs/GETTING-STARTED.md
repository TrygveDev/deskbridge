# Getting started with Deskbridge

This guide takes you from nothing to using one computer from another. No technical knowledge needed. It takes about 10 minutes, most of it waiting for downloads.

**What you need**
- Two (or more) computers: Windows, Mac or Ubuntu Linux.
- An internet connection on both.
- A Google, Microsoft, Apple or GitHub account, to sign in to Tailscale. (Tailscale is free for personal use.)

**What Deskbridge and Tailscale are**
- **Deskbridge** shows another computer's screen in a window, and lets you use it with the keyboard and mouse in front of you.
- **Tailscale** is a free app that connects your own computers to each other privately, wherever they are: at home, at work, on a phone hotspot. Deskbridge uses it so nobody else can reach your computers, and so there are no codes or passwords to type.

You do the same few steps on **each** computer.

---

## Step 1: Install Deskbridge

Open [the download page](https://github.com/TrygveDev/deskbridge/releases/latest) and scroll down to **Assets**. Pick the file for the computer you're on:

| Your computer | Click this file | Then |
|---|---|---|
| **Windows** | the one ending in `windows-x64-setup.exe` | Open it. If Windows says "Windows protected your PC", click **More info**, then **Run anyway**. Click **Install**. |
| **Mac** | the one ending in `macos-universal.dmg` | Open it and drag **Deskbridge** onto **Applications**. Open Deskbridge from Applications. The Mac says it can't check Deskbridge: click **Done**, open **System Settings → Privacy & Security**, scroll down and click **Open Anyway** next to Deskbridge, then confirm. (On macOS 14 or older: Control-click Deskbridge in Applications and choose **Open**.) You only do this once. |
| **Ubuntu** | the one ending in `amd64.deb` | Double-click it. Ubuntu's software installer opens; click **Install**. If it won't, open **Terminal** and type `sudo apt install ~/Downloads/deskbridge_*.deb`, then your password. |

Deskbridge opens and shows a welcome page. Click **Set up this computer**.

## Step 2: Tailscale (Deskbridge does most of it)

Deskbridge checks whether Tailscale is there. If it isn't:

1. Click **Install Tailscale**. Deskbridge downloads it from tailscale.com and starts the install.
   - **Windows** asks "Do you want to allow this app to make changes?". Click **Yes**.
   - **Mac**: an installer window opens. Click **Continue**, **Install**, and type your Mac's password. If the Mac then asks to allow a **VPN configuration** or a **system extension**, click **Allow** (that's Tailscale's private connection).
   - **Ubuntu** asks for your password. Type it and press Enter.
2. Your web browser opens Tailscale's sign-in page. Sign in with Google, Microsoft, Apple or GitHub.
   - No Tailscale account yet? Signing in creates one. It's free.
   - **Use the same account on every computer.** That's what puts them together.
3. Go back to Deskbridge. It notices by itself and moves on.

Already have Tailscale? Deskbridge sees it and skips ahead.

## Step 3: Your other computers

Deskbridge shows the computers it can see. On the first computer this list is empty, and that's fine.

To set up the next computer, click **Email me the link**: you get an email with the download link. Open it on the other computer and repeat Steps 1 and 2 there.

## Step 4 (Mac only): Permissions

A Mac only lets other computers see and control it if you say so. Deskbridge shows two buttons:
- **Screen Recording**: lets your other computers see this Mac's screen.
- **Accessibility**: lets them use its keyboard and mouse.

Each button opens the right page in System Settings. Turn **Deskbridge** on in the list, then come back. You only need these on a Mac you want to control from somewhere else.

## Step 5: Sharing

Leave **Allow remote control** on for a computer you want to use from elsewhere. Click **Finish**.

---

## Connecting

1. On the computer in front of you, open Deskbridge. Your other computers are listed on the right.
2. Click **Connect** next to the one you want.
3. The first time, that computer asks "Allow remote control?". Someone there clicks **Allow**, or **Always allow** if it's your own computer: then it won't ask again.

You now see its screen in a window. Move the mouse to the bottom edge of the window for the controls: picture size, sound, full screen, disconnect.

## If something doesn't work

| What you see | What to do |
|---|---|
| The other computer isn't in the list | Is Deskbridge open on it? Is it signed in to Tailscale with the **same account**? |
| It's listed, but Connect does nothing | On a Windows computer you want to control: if its Deskbridge says the firewall may keep others out, click **Allow through firewall** there. |
| Black picture from a Mac | On that Mac: System Settings, Privacy & Security, Screen & System Audio Recording: turn Deskbridge on, then quit and reopen Deskbridge. |
| Typing or clicking does nothing on a Mac | Same place, under **Accessibility**. |
| The picture stutters | Bottom edge of the window, then pick a lower quality. A cable instead of Wi-Fi helps most. |

Still stuck? [Ask here](https://github.com/TrygveDev/deskbridge/issues/new/choose) and say what you see.
