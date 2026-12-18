"""What an expert knows about the apps people use on Windows.

One short guide per app or site. The planner gets only the guides that fit
the turn: the app (and the site) in the front window, and an app the task
names. Seen on a real PC: with one sheet for everything the planner hunted
through ribbons and search boxes for things a key or an address does in one
line, and the sheet was paid for on every turn whatever was on screen.

Every key here is the app's own documented shortcut. A guide never widens
what the planner may do: sending, deleting and paying still go through the
safety gate, and the guides say so where it matters.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

BROWSERS = ("brave", "chrome", "msedge", "firefox", "opera", "vivaldi")
GUIDE_HINT = "App guide"
MAX_GUIDES = 3


@dataclass(frozen=True)
class Guide:
    name: str
    text: str
    programs: tuple[str, ...] = ()  # the front window's program has one of these in its name
    sites: tuple[str, ...] = ()  # a browser is in front and its title has one of these words
    asked: tuple[str, ...] = ()  # the task has one of these phrases (whole words)


GUIDES: tuple[Guide, ...] = (
    Guide(
        "YouTube",
        'Search in one reply: press ctrl+l, type "youtube.com/results?search_query=WORDS" (a + between words), '
        "press return, wait title with one of the words; then click a video's title or picture. The player's keys "
        "work when no text box has the keyboard: k play or pause, j and l ten seconds back and forward, left and "
        "right five seconds, m mute, f full screen, t theater mode, i mini player, c captions, shift+n next video, "
        "shift+p previous video of a playlist, shift+. faster, shift+, slower, a digit 0 to 9 jumps to that tenth "
        "of the video, / puts the caret in the search box. A click on the video itself pauses or plays it, so "
        "never click it just to give it the keyboard: click an empty part of the page beside it. For an exact "
        "time add &t=SECONDS to the address. An ad: click Skip when it shows, never the ad.",
        sites=("youtube",),
        asked=("youtube",),
    ),
    Guide(
        "Gmail",
        'Search: press ctrl+l, type "mail.google.com/mail/u/0/#search/WORDS", press return. A new mail with its '
        "fields filled, in one reply: press ctrl+t, type "
        '"mail.google.com/mail/?view=cm&fs=1&to=ADDRESS&su=SUBJECT&body=TEXT" (%20 between words), press '
        "return: it opens the draft and sends nothing. Sending is the Send button, and the user is asked first. "
        "Click a mail's row to open it; alt+left goes back to the list.",
        sites=("gmail",),
        asked=("gmail",),
    ),
    Guide(
        "WhatsApp",
        "The search box above the chat list finds a person or a group: click it, type the name, wait 1500, click "
        "the chat in the results. The message box is at the bottom of the open chat: click it and type. Return "
        "sends the message at once, so type only the words the user gave and press return only when they asked "
        "to send it; a line break inside a message is shift+return. A page with a QR code means the user has to "
        "link their phone first: say so and stop.",
        programs=("whatsapp",),
        sites=("whatsapp",),
        asked=("whatsapp",),
    ),
    Guide(
        "Excel",
        "Go to a cell: click it when it is on screen (the column letters run along the top and the row numbers "
        "down the left; the element list names only the first rows, so find the row by its number in the "
        "screenshot), else press ctrl+g, type its address (B7, or Sheet2!A1), press return (that return may wait "
        "for approval); ctrl+home is A1. Decide what the user means once and do the whole job in one reply: "
        "never type a part, stop and start over. Fill cells with the keyboard alone: type a value, then press tab to go "
        "right or press down to go down (both enter the value). Inside the sheet do not use press return: Excel "
        "does not say what has the keyboard, so a return often waits for the user's approval; and never put a "
        "line break inside typed text. A formula starts with = (=SUM(B2:B9)) and is entered with press tab. "
        "ctrl+arrow jumps to the edge of the data and ctrl+shift+arrow selects to "
        "it; ctrl+a the whole table, ctrl+space the column, shift+space the row. f2 edits the cell, escape "
        "cancels the edit. Typing into a cell replaces what was in it, so nothing needs deleting first; press "
        "delete empties the selected cells but always waits for the user's approval. ctrl+shift+l filter buttons on or off, ctrl+t "
        "makes the range a table, alt+= sums, ctrl+1 opens Format Cells, ctrl+b bold, ctrl+; today's date, ctrl+d "
        "fills down, ctrl+r fills right, alt+return a new line inside a cell. ctrl+pagedown and ctrl+pageup next "
        "and previous sheet, shift+f11 a new sheet. ctrl+f find, ctrl+h replace, f12 Save As. alt+q is the search "
        "box that finds any command by name: use it instead of hunting through the ribbon. While a cell is being "
        "edited nothing else works: press tab or escape first. FORMULAS are typed, never built with the "
        "mouse: go to the cell, type the whole formula, press tab. A run of numbers is one formula: "
        "=SEQUENCE(10) writes 1 to 10 down from that cell and =SEQUENCE(10,1,10,-1) writes 10 down to 1 (Excel "
        "2021 and 365; in older Excel type each number with press down after it). The usual ones: =SUM(B2:B9), "
        '=AVERAGE(B2:B9), =MAX(B2:B9), =COUNT(B2:B9), =COUNTIF(A2:A99,"Paid"), =SUMIF(A2:A99,"Paid",B2:B99), '
        '=IF(B2>=50,"Pass","Fail"), =XLOOKUP(E2,$A$2:$A$99,$B$2:$B$99) (older Excel: =VLOOKUP(E2,$A$2:$B$99,2,FALSE)), '
        '=ROUND(B2,2), =B2*18%, =TODAY(), =TEXT(A2,"dd-mmm-yyyy"), =A2&" "&B2. Read the real cell addresses '
        "off the screenshot (the column letters and row numbers), never guess them. A formula for a whole "
        "column is written ONCE, in one reply: click the first cell, type the formula for the first row, press "
        "return, click the first cell again, press shift+down once for every further row (19 times for rows 2 to "
        "21) and press ctrl+d, which copies it down into every selected cell (ctrl+enter would ask the user first). "
        "In that formula every range that must not move is absolute, "
        "with $ (=XLOOKUP(B2,$C$2:$C$21,$B$2:$B$21)); only the first row's own cells stay relative (B2). A lookup "
        "has three parts: the value to find (this row's cell), the range to search, the range to return from; "
        "when the user does not say which column to return, return the column next to the one searched, and say "
        "so in done. Before done, click the first and the last cell of the column and read their formulas in the "
        "formula bar. If the result is still wrong after two tries, stop: say in done what is wrong and which "
        "formula you would use, instead of trying again and again. A cell that shows ##### is only too narrow; "
        "one that shows #NAME?, #REF! or #VALUE! has a wrong formula, and #N/A means the value was not found.",
        programs=("excel",),
        asked=("excel", "spreadsheet", "xlsx"),
    ),
    Guide(
        "Word",
        "Formatting applies to the selected text: select first (ctrl+a for everything, or shift with the arrow "
        "keys), then ctrl+b bold, ctrl+i italic, ctrl+u underline, ctrl+e center, ctrl+l left, ctrl+r right, "
        "ctrl+j justify, ctrl+] and ctrl+[ one point bigger and smaller. ctrl+alt+1, ctrl+alt+2, ctrl+alt+3 make "
        "the paragraph Heading 1, 2, 3 and ctrl+shift+n normal text. ctrl+return a page break, ctrl+k a link, "
        "ctrl+home and ctrl+end the start and the end of the document, ctrl+f find, ctrl+h replace, f7 spelling, "
        "f12 Save As. ctrl+shift+l makes the paragraphs a bullet list; ctrl+1, ctrl+2 and ctrl+5 set single, "
        "double and one-and-a-half line spacing; ctrl+shift+c and ctrl+shift+v copy and paste formatting. For a "
        "table, a picture, a header, page numbers or anything else in the ribbon, press alt+q, type its name "
        "(table, page number, header) and press return. A PDF copy: press f12 and pick PDF in Save as type. "
        "alt+q is the search box that finds any command by name.",
        programs=("winword",),
        asked=("microsoft word", "ms word", "word document", "word file", "in word", "docx"),
    ),
    Guide(
        "PowerPoint",
        "ctrl+m a new slide, ctrl+d duplicates the selected slide. A slide is filled with the keyboard alone: "
        "click its title, type, press ctrl+return for the next text box, type. f5 starts the show at the first "
        "slide and shift+f5 at this one; in the show, right is the next slide, left the previous, escape ends "
        "it. f12 Save As. alt+q is the search box that finds any command by name.",
        programs=("powerpnt",),
        asked=("powerpoint", "ppt", "pptx", "slideshow", "presentation"),
    ),
    Guide(
        "Outlook",
        "ctrl+shift+m a new mail from anywhere in Outlook, ctrl+r reply, ctrl+shift+r reply to all, ctrl+f "
        "forward, ctrl+e the search box, ctrl+1 mail, ctrl+2 calendar. In a new mail the fields come in order "
        "To, Cc, Subject, text: type and press tab to go on. Sending (the Send button, ctrl+return or alt+s) is "
        "only for when the user asked to send, and they are asked first.",
        programs=("outlook", "olk"),
        asked=("outlook",),
    ),
    Guide(
        "File Explorer",
        "ctrl+l is the address bar: type a full path (C:\\Users\\NAME\\Documents) or a place (Downloads, "
        "Documents, Desktop, Pictures) and press return. ctrl+e the search box of this folder, alt+up the folder "
        "above, alt+left back. ctrl+shift+n a new folder: type its name, press return. f2 renames the selected "
        "item: type the new name, press return. return opens the selected item, alt+return its properties. "
        "Typing the first letters of a name selects that item, with no scrolling. ctrl+c and then ctrl+v in "
        "another folder copies; ctrl+x and then ctrl+v moves. ctrl+shift+6 details view, ctrl+shift+2 large "
        "icons, ctrl+n another Explorer window. press delete sends the selection to the Recycle Bin: only when "
        "the user asked to delete it.",
        programs=("explorer",),
        asked=("file explorer", "folder", "folders", "rename", "recycle bin"),
    ),
    Guide(
        "Notepad",
        "Typing goes where the caret is: click in the text first, and press ctrl+end to write at the end. ctrl+n "
        "a new tab, ctrl+shift+n a new window, ctrl+w closes the tab, ctrl+s save, ctrl+shift+s Save As, ctrl+f "
        "find, ctrl+h replace, ctrl+g go to a line, f5 writes the time and date. When closing asks about unsaved "
        "text, answer as the user asked; if they did not say, leave it open and tell them.",
        programs=("notepad",),
        asked=("notepad",),
    ),
    Guide(
        "Calculator",
        "No clicking is needed: type the sum (digits and + - * /), press return for the result, escape clears. "
        "alt+1 Standard, alt+2 Scientific.",
        programs=("calculatorapp", "calc"),
        asked=("calculator",),
    ),
    Guide(
        "Paint",
        "To draw, pick the tool and the color in the ribbon, then drag on the canvas. ctrl+n new, ctrl+s save, "
        "ctrl+z undo, ctrl+a selects everything, ctrl+w resize, ctrl+e the picture's size, ctrl+shift+x crops to "
        "the selection.",
        programs=("mspaint",),
        asked=("ms paint", "paint app", "in paint"),
    ),
    Guide(
        "Task Manager",
        "The search box at the top filters by name: click it and type the app's name. Select a row and End task "
        "stops it: only when the user asked, and never Kaarya, the terminal it runs in or a part of Windows. "
        "The pages are down the left side: Processes, Performance, App history, Startup apps, Users, Details, "
        "Services.",
        programs=("taskmgr",),
        asked=("task manager",),
    ),
    Guide(
        "VLC",
        "space play or pause, f full screen, m mute, ctrl+up and ctrl+down volume, shift+right and shift+left "
        "three seconds, alt+right and alt+left ten seconds, ctrl+right and ctrl+left a minute, n next, p "
        "previous, s stop, ] faster, [ slower, ctrl+o open a file.",
        programs=("vlc",),
        asked=("vlc",),
    ),
    Guide(
        "Spotify",
        "space play or pause, ctrl+right next song, ctrl+left previous song, ctrl+up and ctrl+down volume, "
        "ctrl+l the search box: type the song or the artist, press return, then click the result's play button.",
        programs=("spotify",),
        asked=("spotify",),
    ),
    Guide(
        "Teams",
        "ctrl+e search, ctrl+n a new chat; in a call ctrl+shift+m mutes or unmutes and ctrl+shift+o turns the "
        "camera on or off. Return sends a chat message: only the user's own words, and only when they asked to "
        "send it.",
        programs=("ms-teams", "teams"),
        asked=("teams",),
    ),
    Guide(
        "Zoom",
        "In a meeting: alt+a mutes or unmutes, alt+v turns the video on or off, alt+h shows the chat, alt+s "
        "starts or stops sharing the screen (only when asked).",
        programs=("zoom",),
        asked=("zoom meeting", "zoom call", "in zoom"),
    ),
    Guide(
        "Premiere Pro",
        "The panel under the last click takes the keys: click the timeline before a timeline key. space play or "
        "stop; j, k, l play backward, pause, play forward; left and right one frame. v the selection tool, c the "
        "razor; ctrl+k cuts the clip at the playhead; shift+delete removes the selected clip and closes the gap; "
        "ctrl+z undo. i and o mark in and out. = and - zoom the timeline, \\ shows the whole sequence. ctrl+i "
        "import, ctrl+m export, ctrl+s save.",
        programs=("premiere",),
        asked=("premiere",),
    ),
    Guide(
        "DaVinci Resolve",
        "The pages are the buttons along the bottom: Media, Cut, Edit, Fusion, Color, Fairlight (sound), Deliver "
        "(export); shift+2 to shift+8 switch to them in that order. On the Edit page: space play or stop; j, k, l "
        "backward, pause, forward; a the selection tool, b the blade; ctrl+b cuts the clip at the playhead; "
        "backspace removes the selected clip and leaves a gap, delete removes it and closes the gap; ctrl+z undo; "
        "i and o mark in and out; shift+z fits the timeline to the window, ctrl+= and ctrl+- zoom it. ctrl+i "
        "imports media, ctrl+s saves. To export: the Deliver page, pick a preset, Add to Render Queue, Render "
        "All.",
        programs=("resolve",),
        asked=("davinci", "resolve"),
    ),
    Guide(
        "CapCut",
        "space play or pause, ctrl+b splits the selected clip at the playhead, delete removes the selected clip, "
        "ctrl+z undo, ctrl+i import, ctrl+e export. Text, effects, transitions and audio are the tabs at the top "
        "left: click the tab, then drag an item onto the timeline or click its + button.",
        programs=("capcut",),
        asked=("capcut",),
    ),
    Guide(
        "Clipchamp",
        "space play or pause, s splits the selected clip at the playhead, delete removes it, ctrl+z undo, ctrl+d "
        "duplicates. Media, text, transitions and music are in the bar on the left: click one, then drag an item "
        "to the timeline or click its + button. The Export button is at the top right: click it and pick the "
        "quality.",
        programs=("clipchamp",),
        asked=("clipchamp", "video editor"),
    ),
    Guide(
        "Audacity",
        "space play or stop, r record, p pause, home and end the start and the end. Select audio by dragging on "
        "the track, or ctrl+a for all of it; delete removes the selection, ctrl+t keeps only the selection, "
        "ctrl+l silences it, ctrl+z undo. ctrl+1 zoom in, ctrl+3 zoom out, ctrl+f fit the whole project. "
        "ctrl+shift+i imports an audio file, ctrl+shift+e exports the audio, ctrl+s saves the project. Effects "
        "(Noise Reduction, Normalize, Amplify, Fade In, Fade Out) are in the Effect menu and work on the "
        "selection: select first.",
        programs=("audacity",),
        asked=("audacity", "audio editor"),
    ),
    Guide(
        "Terminal",
        "A command typed here runs with the user's rights at once. Type only a command the user dictated or "
        "plainly asked for, and never one that deletes, formats, downloads and runs something, or changes the "
        "system unless those were their own words. The window titled Kaarya is this assistant's own console: "
        "never type into it and never close it.",
        programs=("windowsterminal", "cmd", "powershell", "pwsh", "conhost"),
        asked=("command prompt", "powershell", "terminal"),
    ),
    Guide(
        "Google Sheets",
        'A new sheet in one reply: press ctrl+t, type "sheets.new", press return. Cells work as in Excel: type a '
        "value, then press tab to go right or press down to go down; a formula starts with = and is entered with "
        'press tab (=SUM(B2:B9), =SEQUENCE(10), =IF(B2>=50,"Pass","Fail"), =VLOOKUP(E2,A2:B99,2,FALSE)). '
        "ctrl+space selects the column, shift+space the row, ctrl+a everything; ctrl+d fills down, ctrl+r fills "
        "right (the selected range from its top or left cell); ctrl+f find, ctrl+h find and replace, "
        "ctrl+z undo. alt+/ is the search of all menus (type insert row, freeze, chart, filter, sort, download "
        "and press return): use it instead of hunting through menus. ctrl+/ lists every shortcut. Everything is "
        "saved by itself. Sharing is the Share button at the top right: only when the user asked, and they are "
        "asked first.",
        sites=("sheets",),
        asked=("google sheets", "google sheet"),
    ),
    Guide(
        "Google Docs",
        'A new document in one reply: press ctrl+t, type "docs.new", press return. ctrl+alt+1 to ctrl+alt+6 make '
        "the paragraph a heading of that level and ctrl+alt+0 normal text; ctrl+b bold, ctrl+i italic, ctrl+u "
        "underline; ctrl+shift+7 a numbered list and ctrl+shift+8 a bullet list; ctrl+shift+l left, ctrl+shift+e "
        "center, ctrl+shift+r right, ctrl+shift+j justify; ctrl+k a link; ctrl+enter a page break; ctrl+alt+m a "
        "comment; ctrl+shift+c the word count; ctrl+shift+v pastes without formatting; ctrl+f find, ctrl+h find "
        "and replace. alt+/ is the search of all menus (table, image, header, page number, download): use it for "
        "anything else. A PDF or a Word copy: press alt+/, type download, pick the format.",
        sites=("docs",),
        asked=("google docs", "google doc"),
    ),
    Guide(
        "Google Slides",
        'A new deck in one reply: press ctrl+t, type "slides.new", press return. ctrl+m a new slide, ctrl+d '
        "duplicates the selected slide or object, ctrl+f5 presents from this slide and ctrl+shift+f5 from the "
        "first, escape ends the show. Click a text box and type. alt+/ is the search of all menus (layout, "
        "theme, image, transition).",
        sites=("slides",),
        asked=("google slides",),
    ),
    Guide(
        "Google Meet",
        "ctrl+d turns the microphone on or off and ctrl+e the camera. A new meeting: press ctrl+t, type "
        '"meet.new", press return. Join now, Present now and Leave call are buttons on the page: join, present '
        "or leave only when the user asked.",
        sites=("meet",),
        asked=("google meet",),
    ),
    Guide(
        "Google Calendar",
        'A new event with its form open: press ctrl+t, type "calendar.google.com/calendar/r/eventedit", press '
        "return; fill the title, the date and the times, then Save. Adding guests sends them mail: only when the "
        "user asked.",
        sites=("calendar",),
        asked=("google calendar",),
    ),
    Guide(
        "Slack",
        "ctrl+k jumps to a channel or a person: type the name, press return. ctrl+n a new message, ctrl+g search "
        "everything, ctrl+f search in this conversation, ctrl+shift+a all unread, ctrl+o upload a file, "
        "ctrl+shift+y set your status, ctrl+shift+h starts or leaves a huddle and ctrl+shift+space mutes it. In "
        "the message box shift+return is a new line and return sends at once: type only the user's own words, "
        "and send only when they asked. ctrl+/ lists every shortcut.",
        programs=("slack",),
        sites=("slack",),
        asked=("slack",),
    ),
    Guide(
        "OneNote",
        "Click anywhere on the page and type: a note starts there, and everything is saved by itself. ctrl+n a "
        "new page, ctrl+t a new section, ctrl+e search all notebooks, ctrl+f search this page, ctrl+1 a to-do "
        "box, ctrl+. a bullet list, ctrl+/ a numbered list, ctrl+b bold.",
        programs=("onenote",),
        asked=("onenote",),
    ),
    Guide(
        "PDF",
        "In Acrobat: ctrl+f find, ctrl+shift+n go to a page by its number, home and end the first and the last "
        "page, right and left the next and the previous page, ctrl+0 fit the page, ctrl+1 actual size, ctrl+2 "
        "fit the width, ctrl+shift+plus rotates, ctrl+l full screen, ctrl+p print. A PDF opened in Edge or "
        "Chrome has its own bar at the top: the page box (click it, type the page number, press return), zoom, "
        "rotate, print and save. To make a PDF from any app: press ctrl+p, pick Microsoft Print to PDF as the "
        "printer, press Print, then give the file a name.",
        programs=("acrobat", "acrord32"),
        asked=("pdf",),
    ),
    Guide(
        "Photoshop",
        "Work is done on the selected layer: look at the Layers panel on the right before editing. Tools are "
        "single keys: v move, m marquee, l lasso, w quick selection or magic wand, c crop, b brush, e eraser, g "
        "gradient or paint bucket, t text, i eyedropper, z zoom, h hand; [ and ] make the brush smaller and "
        "bigger; x swaps the two colors and d resets them. ctrl+t free transform (return applies it, escape "
        "cancels), ctrl+d deselect, ctrl+shift+i inverts the selection, ctrl+j copies the layer, ctrl+shift+n a "
        "new layer, ctrl+e merges it down, ctrl+z undo. ctrl+l Levels, ctrl+m Curves, ctrl+u Hue and "
        "Saturation, ctrl+alt+i Image Size, ctrl+alt+c Canvas Size. ctrl+0 fits the picture to the window and "
        "ctrl+1 shows it at 100%. ctrl+s save, ctrl+shift+s Save As, ctrl+alt+shift+w Export As. ctrl+f searches "
        "for any tool or command by name.",
        programs=("photoshop",),
        asked=("photoshop",),
    ),
    Guide(
        "Canva",
        "While no text box is being typed in, single keys add things: t a text box, r a rectangle, l a line, c a "
        "circle, and / opens the search of all actions. ctrl+d duplicates, ctrl+g groups, ctrl+shift+g ungroups, "
        "ctrl+] and ctrl+[ move forward and backward, delete removes, ctrl+z undo, ctrl+enter adds a page. The "
        "bar on the left has Templates, Elements, Text and Uploads. The Share button at the top right has "
        "Download: pick the file type there.",
        programs=("canva",),
        sites=("canva",),
        asked=("canva",),
    ),
    Guide(
        "Notion",
        "ctrl+p finds any page: type its name, press return. ctrl+n a new page. On a page type / for the list of "
        "blocks (heading, to-do list, table, toggle, page), keep typing its name and press return to insert it.",
        programs=("notion",),
        sites=("notion",),
        asked=("notion",),
    ),
    Guide(
        "TallyPrime",
        "Tally is worked with the keyboard, not the mouse. alt+g is Go To: type the name of a report, a voucher "
        "or a master (Day Book, Balance Sheet, Ledger) and press return. In vouchers: f4 Contra, f5 Payment, f6 "
        "Receipt, f7 Journal, f8 Sales, f9 Purchase, alt+f5 Debit Note, alt+f6 Credit Note, f10 the list of all "
        "voucher types, f2 the date. alt+c creates a missing ledger or item from the field the caret is in. "
        "return goes to the next field (it may wait for the user's approval), escape goes back one screen, and "
        "ctrl+a accepts and saves the screen. An entry in the books is the user's own record: enter only the "
        "names and figures the user gave, never accept (ctrl+a) a voucher the user did not ask to save, and "
        "say in done exactly what was entered.",
        programs=("tally",),
        asked=("tally", "tallyprime", "tally prime"),
    ),
    Guide(
        "Snipping Tool",
        "press win+shift+s dims the screen: drag over the area to capture (the small bar at the top switches to "
        "a window or the full screen). The picture is on the clipboard: press ctrl+v where it should go. In the "
        "Snipping Tool window ctrl+n starts a new capture and ctrl+s saves the picture as a file.",
        programs=("snippingtool",),
        asked=("screenshot", "screen shot", "snip"),
    ),
    # Last: the general one for whichever browser is in front.
    Guide(
        "Browser",
        "ctrl+l is the address bar: type an address or a search there and press return. Go straight to results "
        "with an address instead of clicking a site's search box (a + between words): "
        "google.com/search?q=WORDS, youtube.com/results?search_query=WORDS, google.com/maps/search/WORDS, "
        "amazon.in/s?k=WORDS, flipkart.com/search?q=WORDS, en.wikipedia.org/wiki/Special:Search?search=WORDS. "
        "ctrl+t new tab, ctrl+w close tab, ctrl+shift+t reopen a closed tab, ctrl+tab and ctrl+shift+tab next "
        "and previous tab, ctrl+1 to ctrl+8 the tab at that place, ctrl+9 the last tab. ctrl+f find on the page, "
        "ctrl+h history, ctrl+j downloads, ctrl+d bookmark, ctrl+shift+n a private window (Firefox: "
        "ctrl+shift+p), ctrl+r reload, alt+left back, ctrl+0 normal zoom; space and shift+space a page down and "
        "up, home and end the top and the bottom. The tab strip names every open tab: click a tab that is "
        "already open instead of loading its page again.",
        programs=BROWSERS,
        asked=("google", "search for", "search the web", "website", "web page", "amazon", "flipkart", "wikipedia"),
    ),
)

_FRONT = re.compile(r"^(?P<title>.*?)\s*\((?P<program>[^()]*)\)(?:\s*\[[^\]]*\])*\s*$", re.S)


def front_parts(front_window: str | None) -> tuple[str, str]:
    """(title, program) of a front_window label such as "Inbox - Gmail - Brave (brave) [full screen]", in lower case."""
    if not isinstance(front_window, str):
        return "", ""
    m = _FRONT.match(front_window.strip())
    if not m:
        return front_window.strip().lower(), ""
    return m.group("title").lower(), m.group("program").strip().lower()


def _words(s: str) -> list[str]:
    return re.findall(r"[a-z0-9]+", s.lower())


def _has_phrase(words: list[str], phrase: str) -> bool:
    want = phrase.split()
    return any(words[i : i + len(want)] == want for i in range(len(words) - len(want) + 1))


def guides_for(front_window: str | None, task: str = "") -> list[Guide]:
    """The guides for this turn, most specific first: the site in front, an
    app the task names, the app in front. At most MAX_GUIDES."""
    title, program = front_parts(front_window)
    title_words = _words(title)
    browser = any(b in program for b in BROWSERS)
    task_words = _words(task or "")
    site, asked, app = [], [], []
    for g in GUIDES:
        if browser and any(w in title_words for w in g.sites):
            site.append(g)
        elif any(_has_phrase(task_words, p) for p in g.asked):
            asked.append(g)
        elif program and any(p in program for p in g.programs):
            app.append(g)
    return (site + asked + app)[:MAX_GUIDES]


def hint_for(front_window: str | None, task: str = "") -> str | None:
    """One prompt line with this turn's guides, or None."""
    guides = guides_for(front_window, task)
    if not guides:
        return None
    return " ".join(f"{GUIDE_HINT} ({g.name}): {g.text}" for g in guides)
