// Whether the mouse or the keyboard is in use, as `data-whatinput` on the page (see index.css). Only
// keys that move around count: ⌘C after a click must not draw a ring around what was clicked.
import whatInput from 'what-input';

whatInput.specificKeys(['Tab', 'Enter', ' ', 'Escape', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown']);
