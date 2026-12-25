@id("example-vm-exec")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.exec",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-copy-in")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.copy-in",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-copy-out")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.copy-out",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-session-list")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.session.list",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-session-stop")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.session.stop",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-session-close")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"vm.session.close",
    resource == Dekopon::Provider::"vm"
) when { context has agent && context.agent == "example-agent" };

@id("example-vm-token")
permit(
    principal == Dekopon::Principal::"example-caller",
    action == Dekopon::Action::"secret.use",
    resource == Dekopon::Secret::"drn:secret:vm/token"
) when {
    context.provider == "vm" && context.sink == "httpBearer"
    && ["vm.exec", "vm.copy-in", "vm.copy-out", "vm.session.list", "vm.session.stop", "vm.session.close"].contains(context.capability)
};
