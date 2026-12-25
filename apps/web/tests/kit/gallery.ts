// The components beside the rules of today's style.css, which must not leak
// into them.
import { mount } from 'svelte';
import '../../src/lib/tokens.css';
import '../../src/style.css';
import Gallery from './Gallery.svelte';
mount(Gallery, { target: document.getElementById('app')! });
