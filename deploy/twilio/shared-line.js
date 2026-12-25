// The Call Script on the shared voice line, +1 510 800 2090: a Twilio
// Function at `/shared-line` in the `office-line` service.
//
// The forwarding phone is the Twilio environment variable
// SHARED_LINE_FORWARD_TO, never a value in this file. The menu and the deploy
// steps are in docs/third-party-integrations.md.
const VOICE = { voice: 'Polly.Joanna-Neural' };
const MENU = {
  1: { name: 'Guieb and Shook', to: () => '+19296796909' },
  2: { name: 'Daybridge Divorce', to: (context) => context.SHARED_LINE_FORWARD_TO, screen: true },
  3: { name: 'Vesta Estate Planning', to: (context) => context.SHARED_LINE_FORWARD_TO, screen: true },
  4: { name: 'Cinch Compliance' },
  5: { name: 'Abhaya Immigration' },
  6: { name: 'Signals' },
};

exports.handler = function (context, event, callback) {
  const twiml = new Twilio.twiml.VoiceResponse();
  const say = (node, text) => node.say(VOICE, text);
  const url = (step, extra = '') => `/shared-line?step=${step}${extra}`;
  const step = event.step || 'menu';
  const tries = parseInt(event.tries || '0', 10);
  const key = step === 'route' ? event.Digits : event.key;
  const line = MENU[key];

  if (step === 'menu') {
    // Silence or a wrong key replays the menu once, then takes a message.
    if (tries >= 2) {
      twiml.redirect(url('voicemail'));
    } else {
      const gather = twiml.gather({ numDigits: 1, timeout: 6, action: url('route', `&tries=${tries}`) });
      say(gather, 'Thank you for calling.');
      for (const [digit, { name }] of Object.entries(MENU)) say(gather, `For ${name}, press ${digit}.`);
      twiml.redirect(url('menu', `&tries=${tries + 1}`));
    }
  } else if (step === 'route' && !line) {
    say(twiml, 'Sorry, that is not one of the options.');
    twiml.redirect(url('menu', `&tries=${tries + 1}`));
  } else if (step === 'route' && line.to) {
    say(twiml, `Connecting you to ${line.name}.`);
    const dial = twiml.dial({ timeout: 20, action: url('after-dial', `&key=${key}`), callerId: event.From });
    dial.number(line.screen ? { url: url('screen', `&key=${key}`) } : {}, line.to(context));
  } else if (step === 'screen') {
    // Heard only by the person who picks up, so a cell's own voicemail never takes the call.
    const gather = twiml.gather({ numDigits: 1, timeout: 8, action: url('screen-accept') });
    say(gather, `Call for ${line ? line.name : 'the shared line'}. Press 1 to accept.`);
    twiml.hangup();
  } else if (step === 'screen-accept') {
    if (event.Digits !== '1') twiml.hangup();
  } else if (step === 'after-dial') {
    const bridged = event.DialBridged
      ? event.DialBridged === 'true'
      : event.DialCallStatus === 'completed';
    if (bridged) twiml.hangup();
    else twiml.redirect(url('voicemail', `&key=${key}`));
  } else if (step === 'route' || step === 'voicemail') {
    // The office line's own voicemail step records the message and emails it.
    if (line) say(twiml, `You have reached ${line.name}. Please mention ${line.name} in your message.`);
    twiml.redirect('/ivr?step=voicemail');
  } else {
    twiml.hangup();
  }
  return callback(null, twiml);
};
