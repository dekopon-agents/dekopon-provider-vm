@id("blue-vm")
permit(
    principal == Dekopon::Principal::"blue-caller",
    action in [
        Dekopon::Action::"vm.exec", Dekopon::Action::"vm.copy-in", Dekopon::Action::"vm.copy-out",
        Dekopon::Action::"vm.session.list", Dekopon::Action::"vm.session.stop", Dekopon::Action::"vm.session.close"
    ],
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "blue-agent" };

@id("blue-runner")
permit(
    principal == Dekopon::Principal::"blue-caller",
    action == Dekopon::Action::"secret.use",
    resource == Dekopon::Secret::"drn:secret:vm/blue"
) when {
    context.provider == "vm" && context.sink == "httpBearer"
    && ["vm.exec", "vm.copy-in", "vm.copy-out", "vm.session.list", "vm.session.stop", "vm.session.close"].contains(context.capability)
};

@id("green-vm")
permit(
    principal == Dekopon::Principal::"green-caller",
    action in [
        Dekopon::Action::"vm.exec", Dekopon::Action::"vm.copy-in", Dekopon::Action::"vm.copy-out",
        Dekopon::Action::"vm.session.list", Dekopon::Action::"vm.session.stop", Dekopon::Action::"vm.session.close"
    ],
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "green-agent" };

@id("green-runner")
permit(
    principal == Dekopon::Principal::"green-caller",
    action == Dekopon::Action::"secret.use",
    resource == Dekopon::Secret::"drn:secret:vm/green"
) when {
    context.provider == "vm" && context.sink == "httpBearer"
    && ["vm.exec", "vm.copy-in", "vm.copy-out", "vm.session.list", "vm.session.stop", "vm.session.close"].contains(context.capability)
};

@id("blue-buyer")
permit(
    principal == Dekopon::Principal::"blue-caller",
    action == Dekopon::Action::"secret.use",
    resource == Dekopon::Secret::"drn:secret:site/buyer"
) when {
    context.provider == "vm" && context.capability == "vm.exec" && context.sink == "vmPrecondition"
};

// The runner lets every caller start every profile. This keeps `qa` for blue. The path starts with
// whatever path `baseUrl` has.
@id("qa-is-blues")
forbid(principal, action, resource)
when { context has request }
when { context.request.url.path like "/v1/sessions/qa.*" }
unless { principal == Dekopon::Principal::"blue-caller" };
