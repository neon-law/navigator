---
title: "Inference"
description: "Inference is running a trained model on an input to produce an output."
---

In [Assistant Chat](assistant-chat.md), an inference request gives the [LLM](llm.md) instructions and conversation
context. An inference request can return a response or ask to call a tool. If the assistant runs the tool, it can give
the result to the model in another inference request.

Code: `gateway::CompletionRequest`, `gateway::CompletionResult`.

Inference uses the model's existing parameters. Training updates those parameters.
