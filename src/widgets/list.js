// Every widget there is, in packages, in the order the widget picker lists
// them. Each widget is a folder here holding <kind>.js (which calls
// Widgets.define; see shared/widget-host.js) and <kind>.css. Both the pane
// and the desktop load them all, so a widget written once works on either.
//
// A package is a group of widgets: the built-in ones, and one for each
// app they work with (Steam). Pane settings > Widget packages turns the
// optional ones on and off; while one is off, its widgets can't be added
// and none are placed.
//
// To add a widget: make its folder, and add its name to its package here.
window.WidgetPackages = [
  {
    id: "default",
    name: "Default",
    description: "The widgets built into The Pane.",
    optional: false,
    widgets: ["weather", "calendar", "date", "music", "favorites", "recent", "volume", "brightness", "battery", "notes"],
  },
  {
    id: "steam",
    name: "Steam",
    description: "Your Steam games, what you played last, your friends and your achievements.",
    optional: true,
    widgets: ["steam-games", "steam-recent", "steam-friends", "steam-achievements"],
  },
];

window.WidgetList = window.WidgetPackages.flatMap((p) => p.widgets);
