import { mount } from 'svelte';
import Bench from './Bench.svelte';
import '../src/app.css';

mount(Bench, { target: document.getElementById('app')! });
