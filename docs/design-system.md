# Design system

Flectar Mail's controls are one system. A button, a text field, a select and a
row of tabs share their sizes, corners, edges, type and focus ring, so they look
like they belong together wherever they meet. The values follow
[shadcn/ui](https://ui.shadcn.com) (its `new-york-v4` components), drawn with
the app's own theme colors, so every preset and custom theme keeps working.

The values live in `ui/design-system.slint`, the controls in `ui/components/`,
and how each control is drawn in `ui/looks/flectar` (see Looks). Views pick a control
and a variant, never their own colors, corners or heights.
[`design-system/gallery.slint`](design-system/gallery.slint) shows every control
from the real components. Open it with
`slint-viewer --project-root . docs/design-system/gallery.slint`, and set its
`dark` property to see the dark theme.

## Values

| | Value | In `ui/design-system.slint` |
| --- | --- | --- |
| Small control | 32 px tall | `LayoutMetrics.small-control-height` |
| Control | 36 px tall | `LayoutMetrics.medium-control-height` |
| Large control | 40 px tall | `LayoutMetrics.control-height` |
| Phone control | 44 px tall | `LayoutMetrics.touch-target` |
| Corner base | 10 px, or 0, 5, 15 or 20 px from Settings' Corners | `LayoutMetrics.corner-base`, `LayoutMetrics.corners` |
| Control corners | 8 px, four fifths of the base | `LayoutMetrics.corner-radius` |
| Card and tab track corners | 10 px, the base | `LayoutMetrics.container-radius` |
| Small corners, such as a menu row | 6 px, three fifths of the base | `LayoutMetrics.small-radius` |
| Checkbox corners | 4 px, two fifths of the base, from 2 to 4.5 px | `LayoutMetrics.check-radius` |
| Button label room | 12 px each side | `LayoutMetrics.button-padding` |
| Field and select text room | 12 px each side | `LayoutMetrics.field-padding` |
| Edge of a button | 1 px of the text color at 13%, white at 12% in dark mode | `AppTheme.control-edge` |
| Edge of a field or select | 1 px `input-border` | `AppTheme.input-border` |
| Face of a button | lit from above, a step darker under the pointer | `AppTheme.control-face-top`, `control-face-bottom`, `control-hover-top`, `control-hover-bottom` |
| Neutral fills, faint to strong | the text color over the surface at 4.5%, 7.5% and 10.5% (5%, 8% and 11% in dark mode) | `AppTheme.fill-subtle`, `fill-hover`, `fill-pressed` |
| Under the pointer: a row, a ghost button, the strip's buttons, and a tab track | `fill-hover` | `AppTheme.muted-control-bg` |
| Toggle that is on, a selected list row | `fill-pressed` | `AppTheme.control-on`, `selected-row` |
| Shadow under an outlined control | 1 px down, 2 px blur, 6% black, light theme only | `AppTheme.control-shadow` |
| Shadow under a raised control, such as the chosen tab | 1 px down, 3 px blur, 12% black, light theme only | `AppTheme.raised-shadow` |
| Shadow under a primary or destructive button | its own color at 28%, light theme only | `AppTheme.primary-shadow`, `destructive-shadow` |
| A menu, and a select's list | the surface, a step lighter in dark mode, with a shadow of 16 px blur, 6 px down, in both themes | `AppTheme.popover-bg`, `popover-shadow` |
| A menu's highlighted row | `fill-hover` over the menu's own color | `AppTheme.popover-hover` |
| Destructive text, such as a menu's Move to trash | `destructive`, lighter in dark mode for 4.5:1 | `AppTheme.destructive-text` |
| Keyboard focus ring | the edge turns `accent`, with a 3 px halo of it outside | `FocusRing`, `LayoutMetrics.focus-ring-width`, `AppTheme.focus-ring`, `focus-halo` |
| Labels of buttons and tabs | 14 px at the default text size, medium weight | `TypeScale.body`, weight 500 |
| Values in fields and selects | 14 px, regular weight | `TypeScale.body` |

In the dark theme shadows don't read, so a control's border marks its edge on
its own. A disabled control keeps its look at half opacity.

The neutral fills come from one scale, so a hovered row, a hovered toolbar
button and a tab track are the same gray everywhere. Being the text color over
the surface, they follow every palette and both themes. Use them, or the names
built on them, rather than a gray of a control's own.

Every corner follows the corner base, so one value makes the whole app squarer
or rounder, as shadcn derives its corners from one `--radius`. Settings'
Corners picks it: Square, Small, Default, Large or Larger set the base to 0, 5,
10, 15 or 20 px, and `src/corners.rs` applies the choice to every window. A
corner that isn't one of the named values is the base times its share, such as
`LayoutMetrics.corner-base * 1.2` for a 12 px corner at the default. Things
round by nature stay round, such as avatars, a switch's track, a radio button,
dots and progress bars, with `self.height / 2`. A checkbox never turns round.
Its corner stays between 2 and 4.5 px (`LayoutMetrics.check-radius`), so it
can't pass for a radio button. `scripts/check-design-corners.py` fails the
build when any file has a corner written in fixed pixels.

## Controls

**Button** (`button.slint`) is outlined by default, for most actions, with a
face lit from above. `primary` fills it with the brand color for the main action
of a view or a form, such as New email, New event or Save. Each view or form has
one primary button at most. `destructive` is for removing something, and
`selected` marks a toggle that is on, such as Bold, or the chosen one of a few
options, which looks pushed in. In a dialog that takes the keys itself, `chosen`
marks the button Return presses, and `shows-focus` puts the focus ring on it
once Tab has moved. An answer to a question is an `AnswerButton`. A button is
36 px tall, 32 px in a dense row and 44 px on a phone. Give it room for its
whole label with `min-width: max(64px, self.content-width)`. One that stands in
a toolbar beside its icon buttons says so with `toolbar`.

**Icon button** (`controls.slint`) is ghost by default, with no fill until the
pointer is on it, for toolbar actions such as Previous and Next. `primary` fills
it, as for the floating New email button. Every icon button has a tooltip, on
hover and on keyboard focus. The look says how long the pointer rests before it
shows, where it stands and how it looks (`TooltipMetrics` and `TooltipFace`).
It is a 36 px
square, as tall as a control (`LayoutMetrics.desktop-icon-button-size`, shadcn's
`icon` size), so a toolbar's buttons and fields share one height, and 44 px on a
phone. In a dense row, such as a mail row's quick actions, it is a 32 px square
with a 16 px icon (`LayoutMetrics.small-icon-size`).

**Tabs** (`tabs.slint`) switch between views or sections, such as Week, Month
and Agenda, or the sections of an account's settings. The chosen tab is raised
on a muted track. When the labels don't fit side by side, the tabs stack, unless
`stack-when-narrow` is off for a short set that always fits. Actions stay
outside the tabs. Today moves whichever view is shown to today, so it's a button
beside them. The arrow keys move to the next or previous tab and choose it, and
Home and End go to the first and last, as the
[WAI-ARIA tabs pattern](https://www.w3.org/WAI/ARIA/apg/patterns/tabs/) has it.

**Select** (`select.slint`) chooses one value from a list. It looks like a text
field with a chevron, and its list looks like the app's menus. The list opens
under the field. The keys follow the
[WAI-ARIA select-only combobox](https://www.w3.org/WAI/ARIA/apg/patterns/combobox/examples/combobox-select-only/).
Down, Alt+Down, Return and Space open the list on the chosen value, Up and Home
on the first value, and End on the last. In the list the arrows, Home, End,
Page Up and Page Down move, Return, Space and Alt+Up choose, Tab chooses and
moves on, and Escape closes the list and keeps the value. The value changes only
when one is chosen, so moving through the list or scrolling over it never saves
anything. Finding a value by typing its first letters isn't there yet.

**Menu button** (`menu-button.slint`) shows what its menu chose and opens that
menu: the choice's name, its dot where it has one, and a chevron. The menu is
the app's own and takes its entries as that one does. `on-bar` is for a button
on a bar, such as the one at the window's top, and `selected` is for a choice
that narrows what the view shows. The keys follow the
[WAI-ARIA menu button](https://www.w3.org/WAI/ARIA/apg/patterns/menu-button/).
Return, Space and Down open the menu on its first entry, and a press on the
button of an open menu closes it. Nothing in this fork uses one yet.

**Text field** (`LineEdit` in `controls.slint`) and **text area** (`TextEdit`
in `controls.slint`) take typed text. A text area is at least 80 px tall.
Screen readers call them by their `input-label`, or else by their placeholder,
so each one has at least one of the two.

**Address field** (`AddressField` in `controls.slint`) takes email addresses
separated by commas, such as an event's attendees. It looks like a text field
and wraps the addresses onto more lines as they grow, up to five, then scrolls
to the caret. Return doesn't start a new line.

**Recipient row** (`RecipientRow` in `composer-controls.slint`) is the
composer's To, Cc and Bcc. Each address is a chip that shows the person's name
when it has one, and a chip that isn't an email address takes the destructive
color. What's typed after the chips becomes one at a comma, a semicolon, a line
break or Return, or when the row loses the focus, so a list pasted one address
per line makes a chip of each. Clicking a chip opens a menu with its whole
address, Edit address and Remove, and its × removes it in one click. With
nothing typed, Left and Right move through the chips, Backspace chooses the
last one and removes a chosen one, as Delete does, Return edits it and Escape
lets it go. The lines grow with the text size, and the row shows five of them
before it scrolls. A long address scrolls sideways to keep the caret in view.

**Date field** (`DateField` in `date-field.slint`) takes a date. It shows the
date with its weekday in the UI language's words, and reads it back typed the
way that language writes dates, year first as ISO 8601 has it, or with a
month's name. A date typed without its year is the one nearest the field's.
Its calendar button opens a picker under the field, or in the middle of the
screen on a phone, with 44 px days. The picker always shows six weeks, so it
keeps its height, from the first day of the week in
`DateTimeFields.first-weekday`. It rings today and fills the date chosen, and
its heading opens the months of the year. The keys follow the
[WAI-ARIA date picker](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/examples/datepicker-dialog/).
Down and Alt+Down open it on the field's date, or on today when the text isn't
a date. In it the arrows move by a day and a week, Home and End go to the
week's ends, Page Up and Page Down move by a month and with Shift by a year,
Return and Space choose, and Escape closes it. `earliest` and `latest` limit
the dates it takes.

**Time field** (`TimeField` in `time-field.slint`) takes a time on the user's
clock, 12 or 24 hours as Settings has it. It can be typed in, as in the
[WAI-ARIA editable combobox](https://www.w3.org/WAI/ARIA/apg/patterns/combobox/examples/combobox-autocomplete-none/),
and Down, Alt+Down or its chevron open a list of times 15 minutes apart
(`step`), in the style of the app's menus, on the time nearest the field's.
The list keeps the select's keys.

Both read typed text when they lose the focus, on Return and before their
picker or list opens. Text they can't read stays for correction, the field is
marked, and `error` says what to type, such as "Enter a date such as Tue, Dec
8, 2026", for the form to show under the field. A form calls `commit()` before
it saves and moves to a field that returns false. `form-error` marks a field
with what the form finds wrong, such as an end before the start. The app gives
them the UI language's formats, today and the picker's days through the
`DateTimeFields` global, in `src/date_fields_ui.rs`.

**Search fields** are text fields with `filled`: a soft `fill-subtle` with no
edge at rest, which becomes an outlined field while it has the focus, as the
search fields of macOS, Android and GNOME do. The list's search is 36 px, as
tall as the icon buttons beside it, with the filter button inside it; a
sidebar's is 32 px. A toolbar's 40 px row centers them. They are `clearable`:
while there is text, a clear button as tall as the field sits at its end,
before the filter, and Escape clears too. Clearing puts the caret in the field,
and the button is not a Tab stop, as in the search fields of Windows, macOS
and GNOME. An empty field passes Escape on to the page, such as to close
Settings.

**Menu** (`PopupMenu` in `popup-menu.slint`) is the app's one menu, for a
button's menu and a right-click menu alike. It follows
shadcn's DropdownMenu and is the same on every platform: 4 px inside a 1 px edge
with the control corners, 32 px rows with small corners (44 px on a phone or a
tablet, however wide the window, `PopupMenuSpace.touch`), 14 px titles, checks
and icons in a 16 px column before the titles, a line between groups, and
destructive entries in red (`MenuMetrics`, `MenuRowFace`).

- Its entries are data, `PopupMenuEntry`. An entry that only applies
  sometimes is `hidden`, so one list covers every case. A line separates two
  shown entries whose `group` differs. `model` and `model-titles` add entries
  from a model after the fixed ones, and `trailing` comes after them.
- An entry can have a `dot` of its own color where an icon would be, and a
  `detail`, a few words at its end. With `check-column` the
  checks keep the first column and the icons and dots have the next one, so an
  entry shows its check beside its dot, as WinUI's and AppKit's menus do.
- A submenu is a page. An entry with a `submenu` opens the entries whose
  `parent` names it, in place of the menu and under a Back row, as phone menus
  show them. A submenu has none of its own.
- Put the menu outside a layout. A button opens it with `open-below`, a button
  at the bottom of the window, such as a phone's floating button, with
  `open-above`, and a right click with `open-at`. It opens above its button
  when there's no room below, from the size each window keeps in
  `PopupMenuSpace`.
- The keys follow the
  [WAI-ARIA menu pattern](https://www.w3.org/WAI/ARIA/apg/patterns/menubar/).
  The arrows move and wrap around, Home and End go to the ends, Return and
  Space choose, Right opens a page and Left goes back, and Escape and Tab
  close it. Opened from the keyboard, it highlights its first entry. A
  disabled entry can be highlighted but not chosen.

**A small panel** over the window, such as the composer's palette or a label
picker, stands on `PopoverSurface`, as menus do. A row in it that is lit takes
the surface's `row-fill`, and in a contrast theme its text takes
`ControlMetrics.contrast-ink`. `modal` is for one in the middle of a dimmed
window and `lit` for one that is a single button under the pointer. A
`PopupWindow` covers the window's help, so one
with help on its controls ends with `ActionTooltipLayer { popup: true; }`.

**Badge** (`badge.slint`) shows a short status or count beside what it
describes, such as a folder's unread count, This device or Paid. As
shadcn's Badge, it has the control corners and 12 px medium text, and it's
20 px tall. `neutral` is a count or a plain fact, `accent` what's current or
new, `solid` a strong label such as a calendar's provider, and `destructive` a
problem. The accent tint is see-through, so a selected row's count still
shows.

**Switch** turns a setting on or off at once. **Checkbox** (`CheckBox`, with its
label) is for a form saved with a button, `SelectionCheckBox` chooses items in a
list, and **radio buttons** choose one of a few options shown together.
Checkboxes and radio buttons draw their edge in `AppTheme.secondary`, which is
darker than `input-border`, so they keep the 3:1 contrast WCAG asks of a
control's edge. Each of them sets `accessible-checkable: true` beside
`accessible-checked`, because Slint tells a screen reader nothing about the
state without it.

**Settings rows** (`settings-components.slint`) put a select or a switch on
their title's line, with a description under it.

**The pointer** over a control is `ControlMetrics.press-cursor`, the hand.
`TextLink` and what else opens an address name `MouseCursor.pointer` themselves.

**Text on the accent** is `AppTheme.on-accent`, not white: the accent may be one
the user chose, and a light one takes dark text. Text on another color that
isn't fixed takes `ThemeUtilities.contrasting-foreground`, which is white where
that reads at 4.5:1 and black where it doesn't. Text in the accent's color is
`AppTheme.accent-text`. A link in a message is `AppTheme.light-link` on
light paper and `dark-link` on dark. An error is in
`AppTheme.destructive-text`.

## Dialogs

A dialog is a card in the middle of the dimmed window, a `DialogSurface`. It is
as tall as its contents and scrolls them where the window is lower. Escape,
Android's back and a mouse's back button close the one on top, and so does a
window's close button on a computer. For the last three `ui/app.slint` counts up
`DialogBack.presses`, or `DialogBack.view-presses` for a dialog that Mail or the
calendar opens over itself, and the dialog closes when its count changes.

**A question** (`ConfirmationDialog` in `confirmation-dialog.slint`) asks before
something is done that can't be taken back, or that covers more than the user
may think. Say in `title` what is about to happen and name the act on the button
that does it, Delete and not OK. It has Cancel, and one `alternative-label`
between the two at most. Return presses Cancel at the start. `destructive` is
off for a question that destroys nothing. Set `safe-default` on a question that
is there to make the user think, such as one about sending a password to another
site or sending without a subject. A key held down since before the
question, or pressed with Ctrl, Alt or Cmd, answers nothing. Give a reason that
arrives after the answer to `error`, and the question asks again with it, and
turn `can-confirm` off while the answer is carried out.
`DeleteQuestion` (`ui/dialogs/delete-question.slint`) is the one that asks
before a folder, a label, an address book, a calendar or a saved search is
deleted.

**A form** starts with a `FormTitle` and ends with `FormAnswers`, which puts
Cancel and the button that confirms at the end of a row. A title beside the
form's close button is a `FittingTitle`, which on a phone wraps where every word
has room and otherwise ends in "…". Give `FormAnswers` other buttons as
children, with `has-others`, and they start the row. A form with a third way on,
such as a wizard's Back, ends with `ThreeAnswers`. Leave the room under the last
field to `above` and `below`.

The buttons of both, and a question's answers, stand in a row while their labels
fit and stack where one doesn't (`StackedAnswers`), as in German on a phone.
`DialogMetrics.button-height` and `stacked-button-height` are their heights.

A question's title stands beside its icon in a tinted circle, and its answers at
the end, the one that confirms last. Tab moves what Return presses to the next
button.

## Sidebars

Mail, Calendar, Files, Contacts and Settings build their sidebars from the
same parts, in `sidebar-row.slint` and `sidebar-controls.slint`, with the
measures in `SidebarStyle`. Every sidebar has the same background.

- The top holds the workspace's primary button, such as New email, and
  `SidebarSearch` when the sidebar can be searched. Settings has no primary
  button, so its search is at the top.
- `SidebarGroupLabel` names a group in 11 px small capitals in the secondary
  text color: ALL ACCOUNTS for the rows that span every account, ACCOUNTS above
  the accounts, MY CALENDARS and SETTINGS. It keeps 12 px above it after
  another group and 12 px between its text and the first row, so it reads as
  part of the rows below. An action that adds to the group, such as the + that
  adds an account, sits at the end of its label.
- A row (`SidebarItem`, or `SidebarRowSurface` for rows without a folder's menu)
  is 32 px tall, with 2 px between rows, and 44 px in a phone's drawer. Its
  18 px icon sits after a 22 px gutter, which holds a folder's disclosure arrow,
  and its label starts 30 px after that. A count sits in a badge at the end.
  Hover is a neutral fill, and the one selected row takes the soft accent and a
  semibold label. Rows inside another row, such as subfolders or a storage's
  spaces, indent by 16 px.
- An account heads its rows with its picture or initials, its name and its
  address (`SidebarSectionHeader`, or `SidebarAccountHeading` where the rows
  don't fold).
- Icons take their own color, such as yellow for Starred, unless Settings'
  "Monochrome sidebar icons" is on. Then they are muted, and the selected row's
  icon takes the accent. `SidebarStyle.icon-color` applies that rule. A
  calendar's color shows in its checkbox in both modes, since it's the key to
  the calendar's events.
- Rows end where the primary button ends. A list reaches into the sidebar's
  12 px margin, so its scroll bar, which lies over a list's edge, sits there
  instead of over the rows' counts.
- Actions that aren't places, such as Files' Sharing activity and Transfers,
  sit in a foot under a divider. A storage shows how full it is there, with a
  bar and its sizes.

## On phones

- Controls are 44 px tall, and so are the rows of every menu and every select's
  list, which take that by themselves. A row of buttons stacks into full-width
  buttons whose labels wrap rather than get cut.
- The size of text follows the system's, which is larger than a desktop's: 14 px
  on Android and 17 px on an iPhone where a desktop has 12 px. All of the app's
  text scales with it.
- Stacked buttons put the main action on top and Cancel at the bottom, as
  [Apple's alerts](https://developer.apple.com/design/human-interface-guidelines/alerts)
  do. Other actions go between them. A destructive action, such as Delete, goes
  last of these, just above Cancel, as far from the main action as it can be
  while Cancel stays at the bottom. When the main action is itself the
  destructive one that the person asked for, as in a dialog that asks before
  deleting, it goes on top. A warning whose risky choice overrides it, such as
  opening a link anyway, keeps the safe choice on top and the risky one just
  above Cancel. A narrow window or a long translation stacks the buttons in the
  same order, and Tab and screen readers reach them from top to bottom.
- Tabs stack when their labels don't fit.
- Each workspace's create action, such as New email, is the floating button in
  the bottom corner.
- The app draws behind the system's own bars, as
  [Android](https://developer.android.com/develop/ui/views/layout/edge-to-edge)
  and [Apple](https://developer.apple.com/design/human-interface-guidelines/layout)
  ask. The strip behind the status bar has the color at the head of the page
  that shows (`page-head` in `ui/app.slint`), and a page that opens inside a view
  names its color in the view's `DialogArea.ground`. A page runs on to the
  screen's end, and what ends it, its last row or a foot, keeps
  `WindowChrome.end-inset` clear of the system's bar there. A drawer and a dimmed
  ground reach both ends of the screen.
- A page scrolls from the screen's very side. Its scroll view takes the page's
  whole width and the rows or the fields stand in from it, since a finger that
  comes down beside them means to scroll as well. A drawer's list does the same,
  and a swipe across a message can start beside its row too (`SwipeRow.row-x`).
- The on-screen keyboard covers the end of the window. A dialog ends above it, and
  so does a page with a foot under its fields, such as the composer's bar with
  Send. Take `WindowChrome.keyboard-inset` for those, which is `end-inset` while
  no keyboard shows. A scroll view needs only `end-inset`, since Slint takes the
  keyboard off a scroll view's room by itself.
- A phone held sideways leaves little more than a row, a line of text and a bar
  above its keyboard. The rows above a text scroll there, and the text and the bar
  stay in view, as in the composer. A field without any room to show loses the
  cursor.
- A tap into a field shows the keyboard again after it was put away. A `TextInput`
  does so by itself. Where the app draws the text and lays a `TouchArea` over the
  input, as for a message's text, Rust calls
  `input_method::show_keyboard_again` when the finger lifts.

## Looks

A control is in two parts. The control, in `ui/components/`, is what views use:
its properties, its size, its keys and pointer, its focus and its place in the
accessibility tree. Its face, in the look's folder, `ui/looks/flectar`, is how
it looks in each state: the fill, the edge, the shadow, the text and the icon.
The control hands the face its content and its state and leaves the drawing to
it.

This fork has one look, Flectar Mail's own. The looks of Windows, Material,
Apple's systems and Omarchy that Flectar Mail offers beside it, and the choice
between them, aren't in it. What the views ask of the look stays as it is
there, so that later versions merge easily. All of it is folded away in the
build.

| In the look's folder | What it gives | The app takes it from |
| --- | --- | --- |
| `tokens.slint` | `LayoutMetrics`, `AppTheme` and `TypeScale`: the sizes, the colors and the sizes of text. Then the measures of each area of the app, such as `SidebarMetrics` and `MailListMetrics`, and `ControlMetrics` for what holds for every control | `ui/design-system.slint` and `ui/typography.slint` |
| `font.slint` | `Typeface`, the font every window is set in | `ui/typeface.slint`, which only a window imports |
| A file for each face | The faces below | `ui/look.slint` |
| A file for each part | The parts below | `ui/look-parts.slint` |
| `icons.slint` | `Icons`, the icons by role | `ui/look.slint` |
| `scroll-view.slint` | `ScrollView` and `ListView`, Slint's own | `ui/scroll-view.slint` |
| `host.slint` | Nothing here: what a look would hand the Rust code | `ui/look-host.slint`, which `ui/app.slint` exports |

Those seven files of `ui/` hand the look on. Controls and views import from
them, never from the look's folder.

The app reaches the look as the Slint library `look`, which
`slint-project.json`, beside `Cargo.toml`, names. The tools need to be told it
as well:

- `slint-viewer .` and `slint-compiler .` read the project file. Given a
  single file, they read it with `--project-root .`. An editor's Slint
  extension finds it by itself, for any file of the repository.
- A `slint!` test reads no project file, so one that draws the app's UI names
  the look under its edition: `#[library_path(look) = "ui/looks/flectar"]`.

A value for a view goes in its area's global, never in `LayoutMetrics` or
`AppTheme`. The Rust code reads those two, so Slint keeps each of their
members in every build. The other globals fold away.

| | From `ui/look.slint` |
| --- | --- |
| `Button` | `ButtonFace` |
| `IconButton` and the buttons built on it | `IconButtonFace` |
| `LineEdit`, `TextEdit`, `AddressField`, and through them the date and time fields | `FieldFace` |
| `Select` | `SelectFace`, and `SelectOptionFace` for a value in its list |
| `MenuButton` | `MenuButtonFace` |
| `Tabs` | `TabTrackFace` for the track and `TabFace` for each tab |
| `Switch`, `CheckBox`, `SelectionCheckBox`, `RadioButton` | `SwitchFace`, `CheckBoxFace`, `SelectionCheckBoxFace`, `RadioButtonFace` |
| `TextLink`, `Badge` | `TextLinkFace`, `BadgeFace` |
| A sidebar row | `SidebarRowFace` |
| Keyboard focus | `FocusRing` |
| A tooltip | `TooltipFace` |
| A menu, a select's list, the date and time pickers, a small panel | `PopoverSurface` |
| A menu's row, and the line between two groups | `MenuRowFace`, `MenuLine` |
| The card of a dialog | `DialogSurface` |
| A form's title | `FormTitle` |
| What a question says | `QuestionWords`, or `QuestionHeading` for one that asks for more than an answer |
| A notice over the window, such as Message sent | `NoticeSurface` |
| A card of settings | `CardSurface` |
| A row of the message list | `ListRowSurface` |
| A row that shows where it is pressed | `PressSurface` |
| A workspace's sidebar | `SidebarSurface` |
| What a workspace stands on | `PageSurface` |
| The bar at the window's top, with the tabs or without | `TabStripSurface` |
| The bars at the top of a phone's list | `CompactBarSurface`, and `CompactBarStrip` behind the system's status bar |
| The navigation at the bottom of a phone | `CompactNavSurface` for the bar and `CompactNavItemFace` for each destination |
| Icons | `Icons` |

A face takes its control's content, such as `text` and `icon`, and its state:
`enabled`, `hovered`, `pressed`, `focus-visible`, and `checked`, `selected`,
`chosen`, `current` or `open` where the control has them. It takes every state
its control has, even one it draws nothing for, since Slint drops an input that
nothing reads. It tells the control how much room its content needs, as
`content-width` and `content-height`, and the control sizes itself from that.
A size or an inset that is the look's to choose, such as a switch's
`natural-width` or a field's `text-inset`, is an `out` property of the face
with a plain value, which Slint folds into the control.
A face only draws: it has no touch area, no focus and nothing for the
accessibility tree.

A control places `FocusRing` around itself for keyboard focus.

Where each use of a control can bring its own colors, such as an icon button's
hover fill or a sidebar's selected row, the control works out the color for the
state it's in and hands the face that one `fill`.

A part is a control under the name of what it is for, such as
`export { IconButton as RailButton }`, which Slint builds exactly as it builds
the control.

| | From `ui/look-parts.slint` | What it is |
| --- | --- | --- |
| A destination in the desktop rail | `RailButton` | `IconButton` |
| A sidebar row's unread count | `SidebarCount` | `Badge` |
| The switch at the end of a Settings row | `SettingsSwitch` | `Switch` |
| The mail sidebar's main action | `SidebarAction` | `Button` |
| The active tab of the tab strip | `ActiveTab` | `ActiveTabShape`, the strip's own shape in `ui/components/tab-shape.slint` |
| The answers to a question | `QuestionAnswers` | `AnswerButton`s in a row, or a stack where they don't fit |
| The buttons a form ends with | `FormAnswers`, or `ThreeAnswers` where there is a third way on | `Button`s in a row |

A surface is a face that takes contents. Use `CardSurface` for a card,
`DialogSurface` for a dialog and `PopoverSurface` for what floats over the
window, in place of a `Rectangle` with an edge and corners of its own. A row of
the message list stands on `ListRowSurface`. A row that draws its own fill, in a
list of files or contacts, is a `PressSurface`.

A notice stands on `NoticeSurface`, which also gives the colors of what is on it
(`ink`, `action-ink`, `error-ink` and `hover`).

A scroll view and a list come from `ui/scroll-view.slint`. Never take
`ScrollView` or `ListView` from Slint's `std-widgets`.

Three surfaces carry the window's panes: a workspace's sidebar stands on
`SidebarSurface`, the workspace on `PageSurface` and the bar at the window's top
on `TabStripSurface`. Each is the base of a shared component's root, as in
`WorkspaceFrame inherits PageSurface`, which Slint builds as it built the
`Rectangle` that was there.

The navigation at the bottom of a phone is built the same way.
`CompactNavSurface` is the base of the bar's root and places the destinations,
which are its children. `CompactNavItemFace` is the base of each destination's
root, which adds the touch area and what the accessibility tree hears. The bar
runs across the window. A view's list, the fade at its end and its floating
button end above it and follow it as it slides away.
`ControlMetrics.floating-button-size` is that button's size. The bar is as much
taller as the system's own bar under it, and its ground goes on there.

The bars at the top of a phone's list slide away and come back as the list
scrolls (`ui/components/hide-on-scroll.slint`). They stand on
`CompactBarSurface`. `CompactBarStrip` is the strip above them, behind the
system's status bar, and has the color of whichever page shows.

A slot, such as `ListHeadSlot` around the message list's toolbar, is an empty
`Rectangle` with `@children`, which Slint removes from the build with everything
handed to it. It keeps the places where another look adds to a view.

Views name an icon by its role, `Icons.archive` or `Icons.archive-filled`. The
list, `ui/looks/flectar/icons.slint`, comes from the files in
`ui/icons/lucide`. Three roles are the destinations as the navigation at the
bottom of a phone shows them, `Icons.nav-mail` and its like, each the filled
drawing of its destination. `NAV_GLYPHS` in `scripts/check-looks.py` names them.

`scripts/check-looks.py` fails the build when a file names an icon's file or
imports from the look instead of from the seven files that hand it on, when one
takes a scroll view from Slint's own widgets, when a text takes the red of a
fill, when a face handles input, and when a `slint!` test draws the app's UI
without naming the look. Its `--fix` writes the list of icons and turns each
icon named by file into its role.

### Keeping a face free

Slint builds a face into its control, so the code it generates for a control
and its face is the same as for a control that draws itself. These rules keep
it so. Each came from comparing the generated code, which
`scripts/compare-generated-ui.py` does for a change.

- A face's root carries the shadow, the opacity and the animated colors that a
  control's root can't (see Don't). One of those on its root is also what makes
  Slint build a face into its control. A face without any fills its control by
  percentage, `width: 100%` and `height: 100%`, which does the same, as
  `BadgeFace` and `RadioButtonFace` do.
- The control binds each input plainly, `enabled: root.enabled`. A two-way
  binding keeps a property in every control that would otherwise fold away.
  The exception is a text that the accessibility tree also reads,
  `text <=> root.text` in `Button`.
- A face writes a color as conditions on one input at a time,
  `root.flat ? … : root.outlined ? … : …`, which fold away in a control whose
  variant is fixed.
- A control that is only its drawn surface and a touch area inherits the face
  instead of holding it, as a tab does. A surface replaces the `Rectangle` it
  stands for and takes that one's children.
- Whether a size is best told as a property or as a function differs by
  control. Compare the generated code after adding one.
- Slint copies a component into the one that uses it when that one gives it
  children, a `clip`, an animation, or a `spacing`, `padding` or `alignment` the
  component's own layout doesn't set. A part that many views use keeps what is
  large in a component of its own that is given none of these, as
  `StackedAnswers` does with its `gap` and `FormAnswers` with `FormButtons`.

## Don't

- Don't use the `ComboBox`, `TextEdit`, `CheckBox`, `DatePickerPopup` or
  `TimePickerPopup` of Slint's `std-widgets` for a control people see. They
  draw themselves in Slint's style, not the app's, and the pickers are partly
  in English and start the week on Sunday. Use the date and time fields, and
  take `ScrollView` and `ListView` from `ui/scroll-view.slint`. Layouts such as
  `VerticalBox` are fine.
- Don't use Slint's `ContextMenuArea` or `Menu`. Windows and macOS draw
  them natively, so they don't look like the app, and they don't scroll. The
  system tray's menu is the one the system draws.
- Don't give a view its own colors, corners or control heights. Add a value to
  `ui/design-system.slint` when a control needs one.
- Don't put a shadow, an opacity, `visible` or an animated color on the root
  of a control. Slint then copies the whole control into each place it's used,
  which grew the generated UI by a quarter and ran the release build out of
  memory. The control's face carries them instead (see Looks), as for `Button`,
  `LineEdit` and the others, so Slint builds the control once.
- Don't draw a control in its own file, name an icon by its file, or draw a
  card or a menu's box by hand. The look has a face, a role or a surface for
  each (see Looks).
