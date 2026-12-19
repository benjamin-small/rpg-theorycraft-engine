type JsonObject = Record<string, unknown>;
type Rule = JsonObject & { action: string; when?: string | null };
type Rotation = JsonObject & { rules: Rule[] };

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isRule(value: unknown): value is Rule {
  return isObject(value) && typeof value.action === 'string'
    && (value.when == null || typeof value.when === 'string');
}

function readRotation(json: string): Rotation {
  const value: unknown = JSON.parse(json);
  if (!isObject(value) || !Array.isArray(value.rules) || !value.rules.every(isRule)) {
    throw new Error('Rotation needs a rules array with a string action and an optional condition on each rule.');
  }
  return { ...value, rules: value.rules };
}

function readActions(json: string): string[] {
  const value: unknown = JSON.parse(json);
  if (!isObject(value) || !isObject(value.actions)) {
    throw new Error('SimDef needs an actions object.');
  }
  return Object.keys(value.actions);
}

function button(label: string, onClick: () => void, className?: string): HTMLButtonElement {
  const control = document.createElement('button');
  control.type = 'button';
  control.textContent = label;
  if (className) control.className = className;
  control.addEventListener('click', onClick);
  return control;
}

function label(text: string, field: HTMLInputElement | HTMLSelectElement): HTMLLabelElement {
  const element = document.createElement('label');
  element.append(text, field);
  return element;
}

/** Edit the same priority-list JSON used by the simulator. */
export function showRotationBuilder(
  container: HTMLElement,
  rotationJson: string,
  simJson: string,
  save: (json: string) => void,
  run: () => void,
): void {
  let rotation: Rotation;
  let actions: string[];
  try {
    rotation = readRotation(rotationJson);
  } catch (error) {
    showProblem(container, 'Rotation', error);
    return;
  }
  try {
    actions = readActions(simJson);
  } catch (error) {
    showProblem(container, 'SimDef', error);
    return;
  }

  container.innerHTML = `
    <header class="rotation-heading">
      <h2>Priority list</h2>
      <p>The simulator tries rules from top to bottom. A blank condition uses the action’s cooldown and resource checks.</p>
    </header>
    <ol class="rotation-rules" aria-label="Rules in priority order"></ol>
    <p class="rotation-empty">Add an action to start the rotation.</p>
    <div class="rotation-footer">
      <div class="rotation-add"></div>
    </div>
  `;
  const list = container.querySelector<HTMLOListElement>('.rotation-rules')!;
  const empty = container.querySelector<HTMLElement>('.rotation-empty')!;
  const addAction = document.createElement('select');
  addAction.append(new Option('Choose an action', '', true, true), ...actions.map((name) => new Option(name)));
  addAction.options[0].disabled = true;
  const add = button('Add rule', () => {
    rotation.rules.push({ action: addAction.value });
    update();
    drawRules(rotation.rules.length - 1, 'condition');
  });
  add.disabled = true;
  addAction.addEventListener('change', () => { add.disabled = addAction.selectedIndex === 0; });
  container.querySelector('.rotation-add')!.append(label('New action', addAction), add);
  const runButton = button('Run rotation', run, 'rotation-run');
  container.querySelector('.rotation-footer')!.append(runButton);

  function update(): void {
    save(JSON.stringify(rotation, null, 2));
  }

  function drawRules(focusIndex?: number, focusField = 'action'): void {
    list.replaceChildren(...rotation.rules.map((rule, index) => {
      const row = document.createElement('li');
      row.className = 'rotation-rule';
      const head = document.createElement('div');
      head.className = 'rotation-rule-head';
      const priority = document.createElement('span');
      priority.className = 'rotation-priority';
      priority.textContent = `Priority ${index + 1}`;
      const commands = document.createElement('div');
      commands.className = 'rotation-rule-commands';
      const up = button('Earlier', () => moveRule(index, index - 1));
      up.disabled = index === 0;
      up.setAttribute('aria-label', `Move rule ${index + 1} earlier`);
      const down = button('Later', () => moveRule(index, index + 1));
      down.disabled = index === rotation.rules.length - 1;
      down.setAttribute('aria-label', `Move rule ${index + 1} later`);
      const remove = button('Remove', () => {
        rotation.rules.splice(index, 1);
        update();
        drawRules(Math.min(index, rotation.rules.length - 1));
        if (rotation.rules.length === 0) addAction.focus();
      });
      remove.setAttribute('aria-label', `Remove rule ${index + 1}`);
      commands.append(up, down, remove);
      head.append(priority, commands);

      const fields = document.createElement('div');
      fields.className = 'rotation-fields';
      const action = document.createElement('select');
      action.dataset.field = 'action';
      action.setAttribute('aria-label', `Action for rule ${index + 1}`);
      action.append(...actions.map((name) => new Option(name)));
      if (!actions.includes(rule.action)) {
        action.prepend(new Option(`Unknown action: ${rule.action}`, rule.action));
      }
      action.value = rule.action;
      action.addEventListener('change', () => {
        rule.action = action.value;
        update();
      });

      const condition = document.createElement('input');
      condition.type = 'text';
      condition.dataset.field = 'condition';
      condition.setAttribute('aria-label', `Condition for rule ${index + 1}`);
      condition.placeholder = 'No extra condition';
      condition.spellcheck = false;
      condition.value = rule.when ?? '';
      condition.addEventListener('input', () => {
        const value = condition.value.trim();
        if (value) rule.when = value;
        else delete rule.when;
        update();
      });
      fields.append(label('Action', action), label('When', condition));
      row.append(head, fields);
      return row;
    }));
    empty.hidden = rotation.rules.length > 0;
    if (focusIndex !== undefined) {
      list.children[focusIndex]?.querySelector<HTMLElement>(`[data-field="${focusField}"]`)?.focus();
    }
  }

  function moveRule(from: number, to: number): void {
    const [rule] = rotation.rules.splice(from, 1);
    rotation.rules.splice(to, 0, rule);
    update();
    drawRules(to);
  }

  drawRules();
}

function showProblem(container: HTMLElement, documentName: string, error: unknown): void {
  const message = document.createElement('p');
  message.className = 'rotation-problem';
  const details = error instanceof Error ? error.message : String(error);
  message.textContent = `Open the ${documentName} JSON editor to fix this. ${details}`;
  container.replaceChildren(message);
}
