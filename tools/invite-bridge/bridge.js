'use strict';
// The pathname, not a query string, is the only source of the invitation id.
// Nothing is sent to Postline's API or to a third party on this page.
const match = /^\/invite\/([A-Za-z0-9-]{4,32})\/?$/.exec(window.location.pathname);
const title = document.querySelector('#invite-title');
const description = document.querySelector('#description');
const actions = document.querySelector('#actions');
const hint = document.querySelector('#hint');
if (!match) {
  title.textContent = 'Приглашение не найдено';
  description.textContent = 'Адрес приглашения должен иметь вид /invite/Community.';
  hint.textContent = 'Проверьте адрес или запросите новую ссылку у владельца сервера.';
} else {
  const id = match[1];
  const uri = `postline://invite/${id}`;
  document.querySelector('#invite-id').textContent = `/invite/${id}`;
  document.querySelector('#open-link').href = uri;
  document.querySelector('#copy-link').addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(uri);
      hint.textContent = 'Ссылка для приложения скопирована.';
    } catch (_) {
      hint.textContent = `Скопируйте ссылку вручную: ${uri}`;
    }
  });
  actions.hidden = false;
}
