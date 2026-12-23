// The Extensions screen: turning on, errors, and making one.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { Tab } from './browser';

let t: Tab;
beforeAll(async () => {
  t = await Tab.open();
  await t.goto('/#extensions');
});
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));
const card = (name: string) => t.page.getByRole('article', { name });

describe('extensions', () => {
  it('lists them turned off, and says beware', async () => {
    await card('secret-spotter').waitFor();
    expect(await t.page.getByRole('switch', { checked: true }).count()).toBe(0);
    expect(await t.page.getByRole('complementary', { name: 'Warning' }).textContent()).toContain('the site stares back');
  });

  it('turns one on, and a flag leads to its flow', async () => {
    await card('secret-spotter').getByRole('switch').click();
    await card('secret-spotter').getByText('Running', { exact: true }).first().waitFor();
    expect(await card('secret-spotter').textContent()).toContain('sees your traffic · gives assistants: list_forms');
    await card('secret-spotter').getByRole('button', { name: /^flow \d/ }).click();
    await t.page.locator('.tr.sel').waitFor();
    await t.key('Alt+7');
    await card('secret-spotter').getByRole('switch').click();
    await card('secret-spotter').getByText('Off', { exact: true }).waitFor();
  });

  it('shows what is wrong with one', async () => {
    await card('broken').getByRole('switch').click();
    expect(await card('broken').getByRole('alert').textContent()).toContain('line 2 of broken.mjs');
  });

  it('makes a file from an idea, and asks for the idea first', async () => {
    const box = t.page.getByRole('textbox', { name: 'What should it do?' });
    await t.page.getByRole('button', { name: 'Copy request for your AI assistant' }).click();
    expect(await box.evaluate((el) => el === document.activeElement)).toBe(true);
    await box.fill('Find open redirects');
    await t.page.getByRole('combobox', { name: 'Language' }).selectOption('python');
    await t.page.getByRole('button', { name: 'Create the file' }).click();
    await t.page.getByText('/find-open-redirects.py').first().waitFor();
    await card('find-open-redirects').getByText('Find open redirects').waitFor();
    await t.page.getByRole('button', { name: 'Create the file' }).click();
    await card('find-open-redirects-2').waitFor();
  });
});
